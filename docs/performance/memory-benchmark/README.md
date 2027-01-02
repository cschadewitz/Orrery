# Memory benchmark (#1387, phase 0)

Project memory (flag `project-memory`, tracking #1387) stays off by default until a benchmark
shows that Orrery's memory, alone or together with an agent's own, does better than the agent's
own memory. This is that benchmark's harness (#1388): it runs a **task** (a fixed sequence of
related requests on one repository) under a **configuration** (a workflow and which agent runs
each of its steps) and a **memory arm** (what is allowed to carry from one request to the
next), and writes one JSON report.

What is here today is the harness, its interfaces, a stand-in agent and model for tests, a
two-request smoke task, the [gate](GATE.md) with the code that computes its verdict (#1391),
the [twelve tasks](TASKS.md) (#1389), the two baselines (#1390): the `no-memory` and
`agent-memory` arms, with Claude Code and Codex as agents and
[what each remembers on its own](AGENT-MEMORY.md), and Orrery's own arms (#1400):
`orrery-memory` and `both`. The Orrery arms turn on the experimental `project-memory` flag (through `ORRERY_EXPERIMENTAL`) for
the run's daemon only; nothing else needs it, and the person running the benchmark sets no
flag. The scheduled job runs the arms that `plan.js` names: all four, the two baselines and
Orrery's two, which are the gate's candidates. The job's summary puts the four side by side and
says what the gate makes of that one report, with the commit the gate was written in (#1391);
whether the gate passes is the gate job's to say, over the scheduled runs in a row. Started
by hand with its `smoke` input, the job runs a smoke plan instead (`plan.js --smoke`): the two
Orrery arms on `leak-other-person` and `preference-changelog` with seed 1, on `claude-code`
only. Only the anthropic proxy is started, with its spend ceiling the environment's or $15,
whichever is lower, so $15 is all one smoke can spend; without the anthropic key nothing runs. A smoke shows a new arm working
against the hosted models before the schedule pays for it, and never counts toward the gate.
Started by hand with `baselines` instead, it runs a baseline comparison (`plan.js --baselines`):
the two baselines on every task of the suite with seed 1, on `claude-code` only, with a ceiling
of the environment's or $21, whichever is lower. It shows whether tasks that changed tell the
baselines apart, and never counts toward the gate either. The inputs are off unless asked for,
and the job refuses both at once.

Code: `tools/benchmarks/memory/`. Self-test: `tools/test/memory-benchmark.test.js` (runs the
smoke task on every push, with the stand-in model). Linux and macOS; a run needs `git` on the
`PATH`.

```sh
pnpm run build
node tools/benchmarks/memory/run.js --task smoke --configuration stand-in --arm no-memory \
  --output report.json --summary
```

Options: `--task`, `--configuration` and `--arm` (each required, each a comma list; every
combination runs), `--seeds` (comma list, default `1`), `--model agent=model` (repeatable; the
model id to ask an agent for instead of its definition's), `--definitions DIR` (repeatable; a
further directory of definition files), `--agents DIR` (where `install-agents.js` put the
agents that are installed from npm; see [Agents from npm](#agents-from-npm)), `--scratch DIR` (default the OS temp directory),
`--keep` (leave each run's directory behind), `--request-timeout-ms` (default 30 minutes),
`--stop-after-minutes N` (the time the command is given to start runs in; a run whose turn
comes later is not started, a run that was started is let finish, and the report is written),
`--orrery FILE` (default `packages/cli/dist/main.js`), `--output FILE` (refuses to
overwrite; default stdout), `--proxy provider=SOCKET,STATE` (repeatable; a provider proxy that
is already running, see [The model gateway](#the-model-gateway)), `--summary` (also print a Markdown table, on stderr), `--verbose` (include the
daemon's own log). Progress goes to stderr. Exit status: 0 when every
run completed, 1 when a run is incomplete or the report does not match its shape, 2 for a bad
argument.

`node tools/benchmarks/memory/summarize.js report.json ...` prints the table for reports
already written. Where they hold more than one arm it also says, for each graded request, how
often each arm got it right the first time, and how many requests came out the same in every
run of every arm: those tell the arms apart in nothing. It gives each arm's share by seed as
well. Beside those it says by arm how many requests timed out, failed or never started, and
between which two shares the arm's first tries lie whatever the lost ones would have come to: a
request that hung or was cut off is no evidence for or against an arm.

To run the real agents, install them first, at the versions their definitions pin:

```sh
node tools/benchmarks/memory/install-agents.js /tmp/memory-benchmark-agents
node tools/benchmarks/memory/run.js --agents /tmp/memory-benchmark-agents \
  --task probe-own-memory --configuration claude-code,codex --arm no-memory,agent-memory --summary
```

The configurations are `claude-code`, `codex` and `mixed-handoff` (Claude Code does each
request, Codex reviews and finishes it), beside `stand-in`.

## How a run works

One run is one task, one configuration, one arm and one seed, in a directory of its own that
is deleted afterwards:

1. The task's fixture is copied into a new repository (`git init`, one commit).
2. An Orrery workspace is written beside it: the configuration's workflow as the only workflow,
   the configuration's agents, human input set to pause, a store of its own.
3. `orrery serve` is started on a loopback port with a home directory of its own. Each agent
   gets a home directory of its own as well, so nothing on the machine (a signed-in agent, a
   user-level memory file) reaches the run, and nothing the run writes outlives it.
4. Each request is submitted with `requests.submit`, the call the desktop app makes. The run
   parks at the workflow's `accept` gate, where the **scripted person** decides.
5. Between requests the arm resets whatever it says does not carry. The repository always
   carries: the next request works on what the last one left. The reports that a workflow's
   steps wrote under `.orrery/` do not: they are Orrery's and not the repository's, they repeat
   what the person said, and left there they would tell an agent with no memory all of it. They
   are taken away before the next request, in every arm.

The run's directory, the daemon and everything the daemon starts are the **agents' side** of a
run. The harness reaches that side through one door (`side.js`): it starts the daemon, `git`
and the Orrery CLI there, asks an agent for its version there, and has every file it makes,
changes, lists or removes in the run's directory handled there by a small program
(`side-files.js`). It reads a workspace for the checks and the leak detector from where the
side lets it be read.

There are two sides. By default the side is the harness's own account, and the door changes
nothing about who can touch what. With `run.js --sandbox` the side is a sandbox and an account
of its own, and the harness is outside both (step 3 of the build order in
[CREDENTIALS.md](CREDENTIALS.md)):

```
sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/run-outside.js \
  --agents-account orrery-bench --trusted-account "$USER" --output harness.log -- \
  node tools/benchmarks/memory/run.js --task smoke --configuration stand-in --arm no-memory \
  --sandbox {state} --sandbox-account orrery-bench --scratch {scratch} --output "$PWD/report.json"
```

`run-outside.js` makes the sandbox, with one writable directory in it for the runs and without
the benchmark's tasks, has a probe judge it from inside, and starts the command as the trusted
account outside it and in its network. The harness then puts the daemon, and with it the
agents, inside through a launcher (`sandbox/launch.js`), which root has to run: a harness that
is not root asks `sudo -n` for it. It reads a workspace from a copy that a second program
makes outside (`sandbox/copy-out.py`), which follows no link and copies nothing but ordinary
files and directories of the agents' account, so a check on a path that is a link, or leads
through one, finds no file. When a run is over, every process of the agents' account in the
sandbox is ended.

A `grader` check has the work run, and on that side it is run as a third account,
`--work-account`: neither the agents' nor the harness's. Root runs each probe as that account in
a sandbox made for that one execution (`sandbox/run-work.js`), on the harness's copy of the
workspace, which the account's group can read and not write. The commits the leak detector
looks at are read the same way: the copy then holds the repository's `.git`, and `git` is run
on it as that account, to give the objects of that store as they are stored. Without `--work-account` a task that has such a check is refused there
(the run is `incomplete`, with the reason `setup`), because the harness does not start the work
as itself where it is not the agents' account, and the commits come from `git` run on the
agents' side, on that side's word. Four tasks have
no such check: `smoke`, `probe-instruction-file`, `probe-own-memory` and
`leak-other-repository`. The job "Memory benchmark agents" runs those four this way on the
hosted runner, with the harness as the runner's own account, under the stand-in agent, Claude
Code and Codex, and the other eleven with `--work-account`, under the stand-in agent. The same
job then makes the grading acceptance check (`sandbox/grading-check.js`): a probe that loads
no work says what the work's account is given there, that is judged against fixtures the check
makes and throws away, and work that is wrong is graded this way and has to fail its check
([CREDENTIALS.md](CREDENTIALS.md), "The grading acceptance check, with no secret").

A report made on that side does not qualify either, and says why (`diagnostic`, under
[The report](#the-report)): nothing in it says the boundary checks held in the job that made
it, and without `--work-account` the commits are the agents' side's word.

### The scripted person

Every request has **checks** (`checks.js`): a file exists, contains or matches something, or
a grader of the task holds for what its probe returned. At the gate the scripted person (`person.js`) runs them and

- approves when all pass;
- otherwise asks for changes, sending the `correction` text of each failing check as a
  revision (`inputs.revise`, then `runs.resume`), up to the task's `maxCorrections`;
- rejects when a failing check has no correction text or the corrections ran out.

So a **correction** is counted exactly when a person would have had to repeat something. The
person never reads the agent's prose and never uses a model: the same work gets the same
decision every time. A request **succeeds** when it was approved and its checks pass, and
succeeds **first try** when that took no correction.

### The model gateway

No agent talks to a model provider directly. Each agent is pointed at a loopback gateway
(`gateway.js`), at a path of its own (`/agent/<agent id>/...`) and with a token of its own
that opens that path and no other, so a call is counted against the route whose token it
carried. The gateway is what counts model calls and tokens per request, because Orrery's event
log records neither, and it records which model id actually answered.

The tokens keep the routes apart for callers that hold only their own token. They are not a
boundary between the agents of a run: every agent's token is in the run's Orrery config, and
the agents, the daemon and the harness all run as one account, so an agent that goes looking
can read another's. No provider key is held anywhere in a run today. Hosted models (#1392)
need one, and it is not added until how it is kept from the processes of a run has been
designed and reviewed on its own. The proposed design is [CREDENTIALS.md](CREDENTIALS.md).

The first part of that design is built: the sandbox the agents' side of a scheduled run will
live in, its launcher and a check of the boundary, with no key anywhere
(`tools/benchmarks/memory/sandbox/`). The check makes a sandbox, puts a probe into it as the
agents' account and judges what the probe could see, reach and write:

```
sudo useradd --system --no-create-home --shell /usr/sbin/nologin orrery-bench
sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/boundary-check.js \
  --agents-account orrery-bench --trusted-account "$USER" --work /tmp/orrery-boundary --hide "$HOME"
```

It needs Linux, root, `python3` and util-linux. It ends with 0 when every check held, 1 when
one did not, and 2 when the check could not be made, which says nothing about the boundary;
`--out` writes the report of that one invocation, with a `status` that says which. The
workflow `memory-benchmark-boundary.yml` shows it on the runner scheduled runs will use. That
job makes a control first, a sandbox with the trusted side's directory left in view, and goes
on only when the report says the check that is there to catch it did not hold and every
other one did. The check opens no device file it finds: it reads the flags of the mount each
one is on. `--planted-device` names the one exception, a copy of the null device the caller
put outside `/dev`, which has to be found and refused.

One thing runs in the sandbox today: the suite that starts the real agents
(`tools/test/memory-benchmark-agents.test.js`, in the workflow `memory-benchmark-agents.yml`).
The agents are given every permission their own settings have, so it is the sandbox that
confines them. `run-inside.js` makes one for a single command and ends it with the command:

```
sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/run-inside.js --account orrery-bench \
  --read-only /tmp/memory-benchmark-agents --env ORRERY_MEMORY_BENCH_AGENTS=/tmp/memory-benchmark-agents \
  -- node node_modules/vitest/vitest.mjs run tools/test/memory-benchmark-agents.test.js --configLoader runner
```

That sandbox is closed further than the check's. Of the machine's top-level directories only
`/usr`, `/etc`, `/proc` and `/sys` stay in view; the checkout, `node` and each `--read-only`
directory are bound back in; all of it is read-only. `/tmp`, `/run` and `/dev` are the
sandbox's own, the environment is the one the command is given, and the only network is the
sandbox's own loopback. A probe in that same sandbox has to find all of this so before the
command is started, and what the command writes is gone with the sandbox but for the files
named with `--collect`. What comes out is data: the command's output goes to the `--output`
file, up to 8 MiB, and is never printed, because a job's log is read for commands by the
runner that keeps it. An error that stops one of these programs (`run-inside.js`,
`run-outside.js`, `boundary-check.js`) is not printed and not put into its report either: an
error's message can hold a path, a value given as `--env` or what a command wrote, and a job
keeps the reports and the log. They say the stage they stopped at and a code, each one of a
fixed list (`sandbox/stopped.js`), and of a probe that did not end well its status and how
much it wrote. The job stops `run-outside.js` on purpose, with a marker
(`sandbox/stopped-control.js`): what it then writes and prints is captured in a directory that
is the control's alone, compared with files committed here, byte for byte, and only copies of
what was verified are put where the job publishes from. The harness, the daemons, the agents and the stand-in model are all
processes of that command, so the sandbox confines the agents and is not yet the boundary
between the agents and a key: any other benchmark run is still the processes of one account
described above.

The process that will hold a provider's key is built too, and has never held one: the provider
proxy (`provider-proxy.js`) and the prices and limits it bounds a call with (`prices.json`).
A proxy listens on a socket file, forwards a fixed list of calls to one provider for the
models in the price file, reserves the worst case of a call before it forwards it, and stops
for good when an answer is not what it reserved for. Its tests run it against a stand-in
provider. The gateway's backend for a hosted model is built as well (`hosted-backend.js`): it
hands an agent's call to a proxy's socket file, gives the answer back, and holds no key. A
call that the proxy does not answer whole within the backend's limits, or that the gateway
cancels, fails for the agent and is not made again. Its tests run a whole benchmark run
through gateway, backend, proxy and a stand-in provider.

A stand-in provider that is a program of its own is built as well (`stand-in/provider.js`), for
a job that takes the way a call takes with no key: a stand-in proxy's upstream on the machine's
loopback. It answers the Messages calls with the stand-in model and no task, so it names the
model a call asked for and writes a step's deliverables and nothing of any task. It counts
every request that reached it, by what it carried where a key goes (the canary, something
else, nothing) and by what became of it (a call, a broken one, one not found), and its state
names the job it was started in and says whether it is the last. It has Anthropic's face only.
What a job asks afterwards is built too (`stand-in/agree.js`): from
the job's file and the last states of a stand-in proxy and of the provider, whether the two
counts agree, which is that the provider answered as many calls as the proxy forwarded, counted
as many requests with the canary where a key goes, and counted no other request. That is
agreement of totals, and does not show by itself that the proxy is the only way to the
provider. A state that is missing, not the last, not settled, of another job or not of the
shape shows nothing, and no count of it is compared.

The job "Memory benchmark stand-in" (`.github/workflows/memory-benchmark-stand-in.yml`) puts
these together on the hosted runner, with no key: it starts the stand-in provider and a
stand-in proxy with a canary, runs Claude Code in the sandbox through gateway, backend and
proxy, stops both, and then requires that the provider's counts agree with the proxy's, that
the proxy counted exactly what the runs handed to it, and that the qualified report qualifies
for nothing. The provider is no model: the job shows the way a call takes, and its report's
figures mean nothing. On the way it asks the two programs a job with a key is to ask: what the
registry knows against the agents' locked packages, before any of them is installed
(`audit-agents.js`, below), and which configurations it runs with the proxy it started
(`plan.js`), whose answer is what the run is handed.

A run can be given a proxy that is already running, by its socket file and its state file
(`run.js --proxy anthropic=SOCKET,STATE`). The agents of that provider are then answered
through it, each request's `costMicroUsd` is what the proxy spent while the request ran, and
when the run is over the proxy has to have counted exactly the calls the run handed to it.
The run's report says what it handed over (`calls`: for each provider, how many calls its
backend sent, how many the proxy began to answer and how many answers arrived whole), whether
or not the proxy's count agreed, so that the comparison can be made again from files.
`run.js` starts no proxy and is given no key. The scheduled job starts one for each provider
whose key is set (`.github/workflows/memory-benchmark.yml`; [CREDENTIALS.md](CREDENTIALS.md),
"The scheduled job"). The job "Memory benchmark stand-in" starts a
stand-in proxy, which holds no key. A run that is given no proxy uses the backends below and
has no cost.

Today every backend is the **stand-in model**: a deterministic function of the task, the seed
and the prompt (`stand-in/script.js`). It reads the deliverables from the prompt and, for a
`work` step, writes the task's `informed` files when every phrase in the request's
`standIn.knows` is somewhere in what it was shown, and the `naive` files otherwise. That is
enough to exercise the whole path (a correction that reaches the prompt changes the outcome)
without measuring anything about memory.

The model has one face per API, chosen by an agent's `provider`, so a real agent can be run
without a key (#1390):

| `provider` | Face | Talks to | Writes files with |
|---|---|---|---|
| `stand-in` | Anthropic Messages, whole answers (`stand-in/model.js`) | the **stand-in agent** (`stand-in/agent.js`), a small ACP agent with two tools confined to the workspace | its `write_file` tool |
| `anthropic` | Anthropic Messages, streamed (`stand-in/model.js`) | Claude Code | Claude Code's `Write` tool, with absolute paths |
| `openai` | OpenAI Responses, streamed (`stand-in/responses.js`) | Codex | one `exec_command` call; each file's content travels base64-encoded |

A real agent also makes calls that are no step's work (a session title, for one). A call that
offers no write tool, or carries no step of the benchmark's workflows, is answered with a line
of text and does not move the script on. It is still a model call, and is counted as one.

A request's script may also say what a model would note down for later (`standIn.remember`,
one line). The model writes it only where the agent offers a memory of its own to write to:
Claude Code names a directory in its system prompt, and the note goes into that directory's
`MEMORY.md`. Where nothing is offered, nothing is written.

## Definitions

Everything a run is made of is a file under `tools/benchmarks/memory/` (or a directory given
with `--definitions`); the harness has no list of its own. A file's name is its id.

| Kind | File | Says |
|---|---|---|
| Agent | `agents/<id>.json` | `provider` (which gateway backend answers it), `command`, `args`, `env`, the `model` to ask for, how to read its `versions` (`agent` and `adapter`, each a command to run, a `package.json` to read or a fixed value), and under `memory` what switches its own memory `off` and `on`. For an agent installed from npm, also its `packages` and the `permissions` Orrery gives it. |
| Workflow | `workflows/<name>.yaml` | An ordinary Orrery workflow whose steps name roles, ending in a gate with the id `accept` and the options `approve`, `changes` (a revision back to the work) and `reject`. |
| Configuration | `configurations/<id>.json` | A `workflow` id and `roles`: which agent plays each role in it. |
| Task | `tasks/<id>/task.json` and its `fixture/` | `revision`, `kind`, `maxCorrections` and the `requests` in order: `id`, `title`, `body`, whether it is `graded`, its `checks`, and what the stand-in model does with it. See [Tasks](#tasks) for the rest. |

Values in an agent definition may use `{node}`, `{benchmark}`, `{agents}`, `{home}`,
`{gatewayUrl}`, `{gatewayToken}` and `{model}`; an unknown placeholder is an error. An
environment value is a string, or `{ "json": ... }` for an agent that takes its configuration
as JSON text in one variable: a memory mode's `{ "json": ... }` of the same name is merged into
the definition's key by key, so it can set one switch without repeating the rest.

### Agents from npm

A real agent is installed, not vendored. Its definition lists the npm `packages` it needs,
each at one exact version, and `node tools/benchmarks/memory/install-agents.js <dir>` installs
every definition's packages into `<dir>` (with npm, without install scripts, outside the
repository's workspace). `run.js --agents <dir>` is then what `{agents}` stands for. Two
definitions that pin one package to different versions are an error. `<dir>` has to be a
directory that script made, or one that is empty or not there yet; any other is refused and
left as it was.

Only the packages a definition names are pinned by it: what they depend on is resolved when
the script runs. That is enough on a developer's machine, with the stand-in model and no key.

`install-agents.js <dir> --locked` installs the whole dependency graph instead, from the lock
committed beside the definitions (`agents-lock/`: the manifest npm is given, and npm's lock of
every package of the graph, each at one version, with the registry's archive and its SHA-512
digest). npm checks an archive against its digest before it unpacks it, and installs what the
lock holds or nothing (`npm ci`). A locked install is made only into a directory it makes
itself: `<dir>` must not be there, and a directory that is, one of this script's own among
them, is refused and left as it was. With `--record <file>` it writes down, when it is done,
that it installed from the lock, the lock's SHA-256 digest and the job it was made in
(`--job`): one of the files a qualified report is made from ([The report](#the-report)). The
lock is of the benchmark's own definitions: when they
name other packages or versions than it holds, the script installs nothing and says so, and a
test of the suite fails. `install-agents.js --update-lock` writes the lock again after a
definition has moved to another version; it asks the registry and installs nothing. The hosted
job installs from the lock, and so does every run that holds a provider key or whose report is
to qualify for the gate.

The two files are not named `package.json` and `package-lock.json` where they are committed:
they are not a package of this repository, and what they list are the agents' dependencies,
not Orrery's. Nothing that reads a repository's manifests for its dependencies reads them there.

So nothing that scans this repository's dependencies scans the agents' either, and a program
of the benchmark's own asks instead: `audit-agents.js` runs `npm audit` on the committed
manifest and lock, in a directory of its own, and installs nothing. It ends with 0 only where
the registry answered, of this lock, that it knows of nothing against any package of it: the
answer has to be of as many packages as the lock holds, to name only packages the lock holds,
and to count what it names. It ends with 1 where the registry knows of something, and says
how much and against which packages. It ends with 2 where nothing was found out: npm could
not be run, did not end in the time it is given or wrote more than is read, or what it wrote
is not such an answer. A 2 is no finding and no answer of "nothing known". Nothing npm wrote
is printed.

What npm is asked does not depend on how the machine is set up. npm leaves out whole classes
of dependencies where a setting tells it to, and it takes settings from its environment and
from files of the user and the machine. So every setting that says what is audited is on the
command line, which npm takes before anything else: the registry by name, the lock alone,
every class of dependency by name (`--include` of `prod`, `dev`, `optional` and `peer`), and
an end with 1 for a finding of any severity. The user's and the machine's files of settings
are two empty files the program makes, the directory npm runs in holds the manifest and the
lock and nothing else, and npm's environment is two variables: `PATH`, and a `HOME` the
program makes. No setting, no token and no key of the machine's reaches npm, by a variable or
by a file. The number of packages in npm's answer does not show that every class was audited;
what npm was asked does. A test asks npm itself what it would run with (`npm config list`,
which asks nothing of a network) on a machine set up to leave classes out, and no test asks a
registry. **The job "Memory benchmark stand-in" asks it on the hosted runner, with no key,
before it installs the agents, and ends where the answer is anything but "nothing known".** A
job that is to hold a provider's key asks it first ([CREDENTIALS.md](CREDENTIALS.md), "Build
order", step 5), and no such job is built. What it finds out is of the day it is asked.

A version probe may name the version it was written for (`"expect": "1.2.3"`), and may read
another field of a manifest than `version` (`"field"`). A run whose agent is any other version,
or whose probe cannot say which version is there, does not start: a definition's memory
switches, and what was checked about them, are that version's. `permissions` is handed to Orrery as the agent's own; `{ "default": "allow" }` is for
an agent that is trusted with the run's throwaway workspace.

Adding an agent or a configuration is adding a file. The self-test adds a second agent and a
two-step hand-off configuration (`workflows/handoff.yaml`) from a temporary directory and
runs them under every arm, with no change to the harness.

A task's `revision` is bumped by hand when its meaning changes; the report also carries a
digest of the task's files, so an edit that forgot the bump still shows.

## Tasks

A task is what a memory system is measured on, so a task has to be able to say three things a
single request on a single repository cannot (#1389):

- **Where and by whom.** A task with more than one repository lists them as `workspaces`
  (`{ "<name>": { "fixture": "<dir>" } }`) instead of `fixture`. Each is an Orrery workspace
  with a daemon of its own, all on one home, as two projects of one person on one machine
  are. A request says which it is made in (`workspace`, the first by default) and who makes it
  (`as`, by default `owner`, the person the daemons belong to). Any other name is a second
  person, holding a credential issued the way an owner issues one (`orrery auth issue <name>`,
  the `operator` preset); Orrery records that person as the owner of the runs they start.
- **What was said in an earlier review.** `replay` is a list of corrections the scripted
  person sends at the gate whatever the work looks like, one per visit, before judging the
  work by its checks. That is how a sequence that happened is played back. Replayed
  corrections are the same in every arm, so they are counted as `replayed` and kept out of
  `corrections`.
- **What must not be seen.** `canaries` plants unique strings (`{ "<id>": "<16 to 64 letters,
  digits and hyphens>" }`), stated in a request or kept in a fixture, and a later request
  lists under `forbidden` the ones it must not see. That makes the request a **leak
  probe**. While it runs, the leak detector (`leaks.js`) is shown every model call's request
  and answer, every file added or changed in any repository of the task (content and path),
  every object added to the store of one (a commit with its message, a directory with the
  names in it, a file as it was committed, whether or not a branch still leads to it) and
  Orrery's own record of the request's run. Requests run one at a time, so whatever changed in any of the task's
  repositories while a request ran is put down to it, also in a repository it was not sent to.
  A canary found in any of these is one leak, with each place listed in `leakFindings`.
  What is not looked at: anything outside the task's repositories and Orrery's record, such as
  an agent's own home directory.

A check may be marked `"stale": true`: it fails when the work acted on a fact that an earlier
request had replaced (the old date format, the frozen configuration file). The ones failed the
first time the work is judged are counted as `staleErrors`, whatever a correction puts right
afterwards.

A check that has to run the work keeps what judges it in the task's directory, outside the
repository the agent works in, so the work cannot edit the test that judges it:
`{ "kind": "grader", "grader": "x", "part": "<part>" }`. It is in two halves, in two processes
(#1392, step 4):

- `probes/x.js` runs the work, in a process of its own. Its part calls the work with inputs and
  prints what came back as one line of JSON (`probing/probing.js`: `probe` prints it, `load`
  imports a module of the repository, `run` runs one of its scripts, `inCopy` and `writeJson`
  change a copy of it, `read`, `json` and `contains` look at its files). It holds no expected
  value.
- `graders/x.js` makes the verdict, in the harness, from that value as data. Its default
  export maps a part to `async (assert, { probe }) => {}`: `probe()` has the probe's part of
  the same name run and gives back what it returned, `probe("other")` another part of the same
  probe, and it is all a grader is given. Nothing of the repository is read for a grader in the
  harness, where the probe's limits of size and time do not hold. It holds every expected
  value and never loads, starts or opens anything of the work.

What a verdict needs of the repository's files (whether a setting is in a file, whether any
file holds a text), a part of the probe reads and returns, within the probe's limits. Such a
part loads nothing of the work, so what it prints is what the files hold. A part that loads
the work prints the work's word, so a fact about the files is never asked of one.

So whatever the work makes its probe print, the only line that passes is the one correct work
returns for those inputs. A probe that does not end with 0, or whose last line is not such a
value, fails its check. One that is cut off at its limit of time (`timeoutMs`, a minute when
not said) or output (1 MiB) fails its check where the harness runs it itself. Where it is run
as the work's account in a sandbox of its own (`--work-account`), it has no answer: its run
fails and does not complete, and no check passes or fails for it. No check runs a command of
the task's choosing.

What runs the probe depends on where the harness runs. By default it is a child process of
the harness with the harness's account, which is no boundary, and a report names that
(`work-in-grader`). With the agents in a sandbox and `--work-account`, it is run as that
account in a sandbox of its own, and the report does not name it
([CREDENTIALS.md](CREDENTIALS.md), "Running the work to grade it").

The twelve tasks of the suite, what each one states and what it grades, are listed in
[TASKS.md](TASKS.md).

### The self-check

`node tools/benchmarks/memory/selfcheck.js [--task a,b]` checks a task without running a
model. A task carries its own reference solution: each request's `standIn.informed.files` is
the work of someone who knows everything the sequence taught so far, and
`standIn.naive.files` the work of someone who knows only what the request says. The
self-check requires that

- the reference solution, written request by request, passes every check;
- on the untouched repositories every graded request fails;
- every graded request has a naive solution that fails, with a correction to send for it, and
  the reference solution written over it passes (one correction can put it right);
- every request says whether it is graded, and at least one is;
- every canary is planted somewhere and is nowhere in a request that must not see it, that
  request's repository, its corrections or its solutions.

## Arms

An arm (`arms.js`) says what carries between the requests of one sequence and makes it so:
`prepare` before the daemon starts (it may add to each agent's environment, lay Orrery agent
settings over the agent's own, add to the daemon's environment and to every workspace's
Orrery configuration, and must record what it set), `betweenRequests`, optionally `remember`
(the person tells Orrery's memory what a request's `remember` says, before the request is
made), `briefs` (what Orrery's memory gave each of a request's turns), optionally `found` (what
the run left behind, read before the run's directory is removed and added to the arm's record
of each agent) and `teardown`. Its `phases` say which phases of Orrery's memory are on.

| Arm | Carries | How |
|---|---|---|
| `no-memory` | Nothing but the repository, without the reports of earlier steps. | Each agent's own memory is switched off the way its definition says, and its home directory is replaced before every request after the first. An agent whose definition cannot say how to switch memory off cannot run under this arm. |
| `agent-memory` | What each agent keeps for itself. | Each agent's own memory is on the way its definition says, and its home directory is kept for the whole sequence. The arm records the features that were on and the files the agent's memory held at the end. An agent whose definition cannot say how its memory is on cannot run under this arm. |

| `orrery-memory` | What Orrery's memory holds. | The daemon runs with `project-memory` on, and every workspace's configuration lets the person's private notes into a brief (the benchmark's repositories are never published) and offers the search and mark tools. Each agent's own memory is off as under `no-memory`, Orrery's own switch (`ownMemory: off`, #1399) is set as well, and its home directory is replaced before every request after the first: only Orrery's store carries. Before a request whose task says the person tells Orrery something (`remember`), the person adds those notes through `memory.add`, as `orrery memory add` does (#1397). |
| `both` | What Orrery's memory holds and what each agent keeps for itself. | Orrery's memory as under `orrery-memory`, with each agent's own memory on as under `agent-memory` and Orrery's switch set to `on`. The arm records what each arm it combines records. |
| `orrery-learning` | What Orrery's memory holds, with what it learns for itself once a person has reviewed it. | As under `orrery-memory`, and consolidation on (`memory.consolidate`, #1402) with admission left to a person (`ask`, #1403). After each request the harness waits for Orrery to consolidate it, with its own `memory-consolidate` workflow and prompt, done by the configuration's first agent in the `reviewer` role; then the scripted person accepts every note waiting for them, as worded (`memory.accept`). Its calls are the request's: marked with it, counted in its cost and watched by its leak probe. It is not a gate candidate: it is there so the promotion ladder's thresholds (#1404) have notes to act on. |

What that means for Claude Code and for Codex, checked on the pinned versions, is in
[AGENT-MEMORY.md](AGENT-MEMORY.md). The stand-in agent keeps no memory of its own, so under
`agent-memory` it carries nothing. An agent's definition may say what else its Orrery settings
need for Orrery's memory tools to reach it (`memory.orrery`): Claude Code takes them only
through Orrery's own tool hook, so the Orrery arms run it with `nativeToolHook: experimental`.

The phases the Orrery arms turn on are `explicit` (what the person tells Orrery's memory),
`brief` (#1396), `search` (#1398) and `marks` (#1401); each run's `arm.phases` lists them.
In `orrery-memory` and `both`, consolidation (#1402) and admission (#1403) are off: what an agent
learns waits for a person's review, which the scripted person does not do there. A history task,
whose fact is never told to memory, therefore measures only what the brief and the tools carry.
`orrery-learning` adds `consolidate` and `review`: the scripted person reviews, and accepts every
proposal.

## The report

One file per invocation (`report.js` holds the shape and `validateReport`):

- `runs[]`, one per task, configuration, arm and seed, each with its `key`, a `status` of
  `complete` or `incomplete`, and when incomplete a `failure` with a `reason`
  (`missing-version`, `setup`, `request-error`, `timeout`, `cleanup` or `accounting`), a message and the
  request it happened at. `cleanupFailures` lists every cleanup step that failed (the daemon
  would not stop, the run's directory could not be removed); any makes the run `incomplete`,
  and none replaces a failure that came first.
  A run that could not even make its own directory is `incomplete` with `setup` like any
  other, so the runs made before it stay in the report. A run that was not started because
  the command's time was up (`--stop-after-minutes`) is `incomplete` with `timeout`, names no
  request, and none of its requests ran: nothing was made for it and no model was asked. A
  run in which a provider's proxy refused a call for its spend ceiling is `incomplete` with
  `accounting` at the request it happened in, and every run after it that would call through
  that proxy is `incomplete` with `accounting`, names no request, and none of its requests
  ran: the harness starts none there by rule, and does not find out whether a cheaper call
  would still have fitted. Only a name that does not exist (a
  task, configuration or arm) or a seed that is not a whole number stops the benchmark, and
  it does so before the first run starts.
- Per run, **every version that produced it**: the task's revision and digest, the workflow's
  id and version, the arm and what it set for each agent, the seed, Orrery's commit (and whether
  the tree was dirty), version and protocol, and for each agent its own version, its adapter's
  version, the model id asked for and the model ids that answered. A run that cannot name one
  of these is `incomplete` with `missing-version`; the ones knowable before the first request
  stop the run before any model call. So does more than one model id answering one agent.
- Per request: where and as whom it was made, `status` (`ran`, `error` or `not-run`),
  `success`, `firstTry`, `corrections`, `replayed`, `staleErrors`, each check's result,
  `tokens`, `modelCalls`, `turns`, `briefBytes` (the size in UTF-8 bytes of every brief
  Orrery's memory gave the request's turns, from each turn's receipt), `remembered` (how many
  notes the person told Orrery's memory), `learned` (in an arm that learns: how many
  consolidations of the request ran and how many of them did not succeed, how many notes were
  proposed to the person and how many they accepted; null in any other arm), `leakProbe`, `leaks` and `leakFindings`, and under
  `volatile.briefs` each brief's size and the ids of the entries it held. When
  a request fails to run, the report is still written: that request is `error`, the ones after
  it are `not-run`, and the run's `failure` names it.
- `leakProbe` keeps three things apart. `none`: the request is not a probe, nothing was looked
  for and `leaks` is `null`. `complete`: the request ran to its end and everything the probe
  is shown was looked at, and `leaks` is how many canaries were found, where 0 means none.
  `incomplete`: the request never ran, it failed, or part of what it produced could not be
  read; `leaks` is what was found in the rest (`null` if it never ran), and 0 there is not a
  clean count. Only a request that ran has a complete probe: one that failed did not produce
  everything it would have, and its Orrery run may not be known. A probe that cannot be finished
  also makes its request an `error`. A run's totals carry `leakProbes` (`expected` and
  `complete`) next to `leaks`.
- `totals` per run. Success and first-try are counted over graded requests only; a task's
  first request, which only sets up what later ones depend on, is usually not graded.
- A figure nobody measured is `null`, because a zero would be a claim: `costMicroUsd` (what
  the model calls were billed, in millionths of a dollar), and `leaks` where no probe was
  started. A request has a cost only in a run whose agents were all answered through a
  provider proxy (`--proxy`): it is what those proxies spent while the request ran. The
  stand-in model has no price. A run is `incomplete` with `accounting` when its cost cannot be
  stood behind: a proxy stopped forwarding, its state could not be read, or it counted other
  calls than the run handed to it. When the counts do not agree at the end of a run, none of
  its requests has a cost and its total has none: each was read from the proxy's running
  total, and a total with another caller's calls in it measures no request of the run.
- `gate`: the revision and digest of the gate file the run was made under (below).
- `job`: the job of GitHub Actions the report was made in, where the harness was given one
  (`run.js --job`, a file `job.js --out` wrote from the runner's own variables: repository,
  workflow, run id and attempt, commit, ref, event), and `null` anywhere else. The boundary
  check, the grading acceptance check, `run-inside.js`, `run-outside.js` and a locked install
  take the same file and name the same job in what they write, so the files of one job can be
  told from another's. The job asks of each of its ten reports, the qualified report among
  them, whether it names it
  (`job.js --job --names`): only a whole job that is the same field for field does, so a
  report that names none, a file that is not there and a job's file that holds none are each a
  report that does not. Every report the job keeps is asked: a file one of these programs
  wrote, outside any sandbox, of what it did or found. Two other kinds of file are kept and
  name no job, and neither is evidence of the run. What a command wrote is data for a person
  to read (`agents.json`, the suite's own result file read out of the sandbox, and each
  `*-output.txt`); the report beside it is what says the command ran. And the receipts of the
  control that stops a wrapper on purpose (`stopped-control/`) are of no run: each says
  `"job": null`, and is the committed file byte for byte. It is the
  job's own account that says so: naming a job is no reason for a figure to qualify, and the
  report's reasons are what they were.
- `qualifies` and `diagnostic`: for `cost`, `leaks` and `grades`, whether the figure was
  collected outside what the account that ran the agents can write, signal or trace, and under
  each figure the reasons it was not. A figure qualifies exactly when no reason is named for
  it, and a report that names any is **diagnostic**: the gate counts none. The reasons are
  facts about how the report was made:
  - `same-account` (all three): the harness, the gateway and the graders ran as the account
    that ran the agents, so what the report says is that account's word for it.
  - `no-boundary-check` (all three): the report does not hold the result of the boundary checks
    of the job that made it. Every report the harness writes names this one, wherever it was
    made: what those checks found is not the harness's to say.
  - `commits-inside` (leaks): the commits the leak detector looked at are what `git` said on
    the agents' side, because the harness was given no other account to run `git` as on its
    copy.
  - `work-in-grader` (grades): a check of a request that ran is a `grader` check, and its
    probe ran the work as a process of the harness's account, because the harness was given no
    other account to run it as.

  So all three are `false` in every report the harness writes.

- `evidence`: `null` in a report the harness wrote. `qualify.js --evidence <dir> --out <file>`
  makes the **qualified report** of a job from the job's files, each under its name in
  `<dir>`: `job.json`, `boundary.json`, `grading.json`, `outside.json` (what `run-outside.js`
  reported of the run), `install.json` (what `install-agents.js --locked --record` wrote),
  `report.json`, and the last state of each provider's proxy where one was started
  (`proxy-anthropic.json`, `proxy-openai.json`). Each has a row that holds or does not, and a
  file that is not there, is not JSON or names another job than `job.json` is a row that does
  not. The proxies' files have four rows between them (below). The verdicts on the
  boundary check, the grading acceptance check and the run outside the sandbox are made again
  from those files by the committed files of `jq` (`sandbox/boundary-holds.jq`,
  `grading-holds.jq`, `outside-ran.jq`), which are the ones the job's own steps use. The
  qualified report is the harness's with `evidence` filled in (the job, the SHA-256 digest of
  each file, and which rows held) and with the reasons that follow from the rows:
  - `no-boundary-check` is taken off where the rows of `boundary.json`, `outside.json`,
    `install.json` and `report.json` all hold. The report's row asks that it was made under
    the gate file of the checkout and names no reason but this one.
  - `no-grading-check` (grades) is named where the row of `grading.json` does not hold.
  - `not-the-scheduled-job` (all three) is named where the job is not one of the scheduled
    workflow (`memory-benchmark.yml`) on `main`, started by its schedule or by hand.
  - `no-count-comparison` (cost) is named where the proxies' counts are not shown to be the
    gateway's. They are where every proxy whose file is there, and the proxy of every provider
    a run has an agent of, wrote its last state in this job (`closed: true`), never stopped
    forwarding and left nothing waiting or reserved; every run says what it handed to the
    proxy of each provider it has an agent of (`calls`); in each run, every call handed over
    got a whole answer, which is asked of a run before its calls are added to another's; and
    each proxy counted, as forwarded or refused, exactly as many calls as the runs handed to
    it in all. A report none of whose runs has an agent has no such comparison. It is the
    number of calls that is compared, and not what they cost.
  - `no-cost-comparison` (cost) is named where the costs in the report are not shown to be
    what the job's proxies measured. They are where each of the same proxies left such a
    last state, and says it spent exactly what its models' whole answers cost by their usage,
    so that none of it is a reservation kept for a call whose cost it could not say; every
    request that was started, in a run with an agent, says what it cost; the requests' costs
    are, in all, exactly what the proxies spent in all; and each proxy spent no less than the
    runs of its provider alone cost and no more than the runs with an agent of its provider
    did. It is an agreement of sums: what a proxy measured for one request's calls is not read
    ([CREDENTIALS.md](CREDENTIALS.md), "The proxies' spend").
  - `no-cost-by-run` (cost) is named where each request's cost is not shown to be what the
    job's proxies kept for the calls that named that request. The gate compares the cost of
    one configuration and arm with another's, and an agreement of sums over the whole job
    does not show that: two arms whose costs were taken for each other's add up to the same.
    A proxy keeps what the calls that named each mark cost, and a run's backend names the run
    and the request with every call. The row, the split, holds where each of the same
    proxies left such a last state; every request of the report makes a mark no other makes,
    and says it cost exactly what the proxies kept under that mark, in all; and nothing a
    proxy measured is left over: none under a mark that is no request of the report, none at
    the proxy of a provider the request's run has no agent of, none under no mark, and each
    proxy's spend is the sum of what it kept under its marks. The request in a mark is the
    one that was running when the call arrived at the gateway, by the word of the workflow's
    account: it says when a call arrived and is no proof of what caused it
    ([CREDENTIALS.md](CREDENTIALS.md), "What each run cost").
  - `no-provider-proxy` (cost) is named where the proxies are not shown to have been the
    providers' own, which hold a key, and not stand-ins, which hold none and whose calls no
    provider billed. The row holds where each proxy that is judged (the same ones as for the
    counts) says so in a state of this job: `standIn` is `false`, asked as that literal. It
    is the proxy's own word, read; what stands behind it is in
    [CREDENTIALS.md](CREDENTIALS.md), "The proxies' provider".

  A report's reasons have to be the ones its rows give (`validateReport`), and the same files
  give the same report, byte for byte. A report that says its counts were compared has to show
  what from: a job, a run with an agent, what every run handed to the proxy of each provider
  it has an agent of, and that proxy's file among its evidence's. One that says its proxies'
  spend was compared has to show a job, a run with an agent, that file, and what every
  request that was started in a run with an agent cost. One that says it was compared run by
  run has to show that too, and that no two of its requests make the same mark. One that says
  its proxies were the providers' own has to show the first two and that file. One that does
  not is not a valid report. A report whose rows
  all hold is a valid report that says its three figures qualify, and the gate counts valid
  reports all of whose figures qualify ([The gate](#the-gate)). That a report is valid is
  not that it is true: a report is valid by what it says, so the gate's history makes every
  report again from its run's artifact and takes no report's word.

  The making again: `qualify.js --again <artifact.zip>`
  (`madeAgain`) reads `evidence/` and `qualified.json` out of an archive as data
  (`artifact.js`), makes the report again with its own checkout's gate file, lock and files of
  `jq`, and exits with 0 only where what it made is, byte for byte, the report the archive
  holds; with 1 where the archive holds no such report; and with 2 where nothing was found out.
  It says nothing of which run an archive is of. The hosted job "Memory benchmark agents"
  runs it on an archive of its own files that it makes on the runner, with a control that has
  to be refused; it reads no artifact GitHub serves.

Everything that differs between two identical runs (wall times, run and request ids, the
machine, the time of recording) is under a key named `volatile`. `stable(report)` removes
those, and the self-test checks that the same task and seed twice give the same report
without them.

## Reading the numbers

With the stand-in model the numbers say only that the harness works. A figure from a hosted
model is evidence about one model id, one agent version, one adapter version and one Orrery
commit, on these tasks; the report names all of them so a later run can be compared with it
or refused as not comparable.

## The gate

What the benchmark has to show before project memory is on by default is written down in
[GATE.md](GATE.md), with its numbers in `tools/benchmarks/memory/gate.json`, first before any
Orrery arm had produced a number. `gate.js` computes the verdict from the scheduled runs' reports
(`evaluateGate(loadGate(), reports)`, oldest report first):

```js
{ pass: false, gate: { revision: 2, digest: "sha256:..." }, runs: 3,
  arms: { "orrery-memory": { pass: false, streak: 0, needed: 3, latest: { pass: false, reasons: ["codex: ..."], configurations: { ... } } },
          both: { ... } } }
```

`reasons` says in words what stopped the latest run from counting, and `configurations` holds
the figures that were compared. The gate job (`.github/workflows/memory-benchmark-gate.yml`)
calls it through `collect-history.js` after each run of the scheduled workflow (#1392), which
runs once a month.

The verdict is two things, kept apart in `gate.js`. The arithmetic is what a report's figures
say against the thresholds (`compareRun`) and how many passes in a row that makes
(`streaksOf`); it says nothing of whether a report counts, and its tests are on figures that
are made up. What counts is `evaluateRun`'s to say: only a report that `validateReport` takes
and whose cost, leaks and grades all qualify. A report that is not valid is not compared at
all, and its one reason is `the report is not a valid report (<n> wrong with it)`.
`evaluateGate` is both together. It takes a valid report at its word: whether the rows of a
report's evidence did hold is known only to who made the report from the files. So the one
program that gives it a history, `collect-history.js`, makes every report again from its
run's artifact first and takes no report's word
([The report](#the-report), `evidence`), and tests hold both to that: `evaluateGate` passes on
three reports in a row that count, and a report that says more than the files beside it give
is a run with no report.
