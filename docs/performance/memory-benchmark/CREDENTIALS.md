# Provider keys and evidence in a scheduled benchmark run: the boundary (#1392)

**Status: a design, built in the steps of [Build order](#build-order); "How each claim is
checked" says which parts. The scheduled workflow is built
(`.github/workflows/memory-benchmark.yml`) and names the two secrets in one step. It has run
where a person started it, and not yet by its schedule. Whether a key is set is its
environment's to say and is not written in this repository; with none set a run of it is NOT
RUN. On pull requests its way is taken with a canary and a stand-in provider in place of a key
and a provider. Every row of a job's evidence is judged, so a report can count for the gate.
The gate does not pass: its history holds no run the schedule started with Orrery's own arms,
which are in the scheduled job since #1400, and the gate file's spread is not recorded.**

The scheduled benchmark (#1392) runs Claude Code and Codex against hosted models, so two
provider keys have to exist somewhere in a run. Today nothing in a run holds one, and the
model gateway says why it must stay that way as it is: its per-agent tokens are not a boundary,
because the agents, the daemon and the harness are processes of one account
(`tools/benchmarks/memory/gateway.js`).

The same fact matters a second time. The benchmark's numbers decide whether project memory is
on by default ([GATE.md](GATE.md)). A count or a grade written by the account that runs the
agents and their code is that account's word for it. So this page draws one boundary for two
things: where the keys live, and where the evidence that may count toward the gate is
collected.

## What is run, and what is not trusted

A run starts real coding agents with every permission prompt answered "allow" and Codex's own
sandbox off, because the benchmark measures memory and not confinement. They write and run
code. So everything on the agents' side of a run is treated as able to do anything its account
can do:

- the Orrery daemon that runs the agents, and the agents, as its children;
- the tools the agents run and whatever they install or write;
- the agents' own packages from npm (pinned to exact versions and installed without scripts,
  #1390);
- the work itself, whenever it runs, also when it is run to be graded.

Trusted: the code on `main` (reviewed), the runner image, GitHub Actions and the providers. A
hostile change merged to `main` could send a key anywhere and is not what this design is about.

## The claims

1. **One holder.** A provider's key exists in one process of a run, that provider's proxy, and
   in the environment of the one workflow step that starts it. It is in no file, no command
   line, no log, and in no process on the agents' side.
2. **Another account, in a sandbox.** Every process named under "not trusted" runs as an
   account with no privileges, no capabilities and the "no new privileges" flag, in its own
   process and mount namespaces. It cannot see the proxies, the harness or the gateway as
   processes, cannot signal or trace them, and cannot become their account or root.
3. **No network but its own loopback, and named services on it.** The sandbox has its own
   network namespace with one interface, `lo`. It has no route to any other host and none to
   the runner's own loopback. The services it can reach are the ones listed under "What the
   sandbox can reach", and nothing else: no socket file of the runner, no abstract socket, no
   metadata service.
4. **A narrow door.** A proxy forwards a fixed list of method and path pairs to one fixed host,
   only for models that have a pinned price and limits, only for tools billed in tokens. A
   caller chooses none of: the host, the key, the headers the key travels in.
5. **A hard spend bound.** A proxy reserves the worst case a call can be billed before it
   forwards it, and forwards nothing that would take spend and reservations over the run's
   ceiling. What the providers bill for a run cannot pass the ceiling.
6. **One proxy and one key per provider.** The Anthropic proxy is started without the OpenAI
   key and the other way round.
7. **`main` only.** Keys are secrets of an environment whose deployment branches are `main`,
   as in `plain-rule-judge-eval.yml`. No pull request run receives one.
8. **Evidence that counts is collected outside.** A measurement can count toward the gate only
   when the process that produced it runs outside what the agents' account can write, signal or
   trace. A report says which of its measurements qualify, and the gate counts a report only
   when everything it compares does. Everything else is diagnostic. Work that is run to be
   graded runs inside, as an account stricter than the agents', with nothing of the grader's:
   not its account, its environment, its open files or a path to the report.

What is not claimed: that an agent cannot spend money. It can make model calls up to the
ceiling. And the agents of a run are not separated from each other or from the daemon: they
share an account, with no secret in it and no evidence taken on its word.

## The shape

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/diagrams/memory-benchmark-shape-dark.svg">
  <img alt="Three layers: the workflow's account runs the two provider proxies; the workflow's account joined to the sandbox's network runs the harness and gateway and reaches the proxies only through socket files; the sandbox runs orrery-bench and orrery-work and reaches the gateway layer only over its loopback." src="../../assets/diagrams/memory-benchmark-shape-light.svg">
</picture>

**The sandbox.** The job's own account creates it with root: a network namespace whose only
interface is `lo`; a process namespace with its own `/proc`; an IPC namespace; a mount
namespace in which `/run` and `/tmp` are empty, the runner's home and work directories are not
mounted, and the checkout, the agents' install and one run directory are bound in (the first
two read-only). Every other mount of the runner is read-only there, because a hosted runner has
directories and programs that every account may write, and `/dev` is the sandbox's own, with
six devices and its own terminals. No other mount carries devices there, the sandbox's own
empty places included: a runner also has device files outside `/dev` that every account may
write, and a device file is a device only where its mount lets it be one.
The checkout is bound in without the benchmark's tasks: the graders and the values they expect
stay outside. Processes enter it through one launcher, which sets the account (`orrery-bench`, or
`orrery-work` for work that is run to be graded; each with no supplementary groups and no sudoers
entry), drops every capability, sets "no new privileges", closes every open file but the three
standard ones and starts from an empty environment plus the variables it is given.

**What the sandbox can reach.** On its loopback: the gateway, and whatever its own processes
listen on (the Orrery daemon, an agent's own helpers). That is the whole list. The proxies are
not on it: they listen on socket files in a directory of the runner that only the workflow's
account can open and that is not mounted in the sandbox. Nothing of the runner listens on the
sandbox's loopback, because it is another loopback.

**The proxies.** `tools/benchmarks/memory/provider-proxy.js`, with no dependencies, started
once per provider by the workflow's account, in the only step whose `env:` names a secret:

- It reads its key from one environment variable at start and removes it from `process.env`.
  The key is never an argument: `/proc/<pid>/cmdline` is readable by every account.
- It forwards `POST /v1/messages` and `POST /v1/messages/count_tokens` to
  `https://api.anthropic.com`, or `POST /v1/responses` to `https://api.openai.com`. The host and
  the paths are constants in the file. Any other method or path is answered 404 and never
  reaches the provider. Redirects are not followed.
- Of the caller's headers it forwards a named list (content type, the provider's version and
  beta headers), drops `authorization` and `x-api-key`, and adds the key itself. Of the
  provider's answer it returns the status, the body and a named list of headers.
- It refuses, before anything is sent, a request it cannot bound or price: a model with no
  entry in the committed price file, a tool the provider bills outside token usage (a hosted
  web search, for one: Codex offers one by default, and its definition switches it off), a
  speed, a service tier or a place of inference other than the standard one, or a call that lets
  another model answer (`fallbacks`). A call to OpenAI may hold only what is on a list
  (`OPENAI_FIELDS`, `OPENAI_ITEMS`), so that it is one run of one model over what the call
  holds: no agents the provider runs itself (`multi_agent`, or any `OpenAI-Beta` header), no
  background run, no earlier answer, conversation, item or prompt kept at the provider, and no
  cache write kept longer than the priced 30 minutes, on the call or on any part of it. Tools are looked for wherever a call can offer them: Codex 0.180.0
  offers its newer models every tool in an item of the input (`additional_tools`) and sends no
  `tools`, so a check of `tools` alone would let a hosted one through. A search that Codex runs
  over its own tools (`tool_search` with `execution: "client"`) is billed as tokens and
  passes. This is also what makes cost complete: an agent's side calls on other models
  (titles, memory extraction) either have a price or do not run.
- It writes the standard service tier into every billed call, and for Anthropic the standard
  place of inference (`inference_geo: "global"`), whatever the caller left open. A workspace
  can have US-only inference as its default, which is billed at 1.1 times the standard price
  (platform.claude.com/docs/en/about-claude/pricing, read 2026-12-01), so a call that names no
  place is not a call at the pinned price.
- It logs counts and totals. It never logs a header or a body. Where it is given a state file
  it writes them there after every call, and replaces the file whole each time: the state is
  written to a file beside it that the proxy makes for that one state, with mode 600, and
  that file is moved over the state file. So the harness, which reads the file while the
  proxy runs, reads one state or the next and never part of one, and the state file is
  always a file the proxy made: one that was there before under either name is not written
  to.
- It keeps what the calls of each run's requests cost, by its own measure. A caller may say
  what a call is for in one header (`x-orrery-bench-mark`): a mark, which is lower-case names
  joined by `/`. The proxy sends the header nowhere, since it is not on the list it forwards,
  and does not know what a mark means. For each mark it keeps how many calls that named it
  were forwarded and what their whole answers cost by their usage, in the way it keeps them
  for each model, and the same for the calls that named none. A reservation that was kept as
  spend is under no mark: it is a bound and no measurement. A call that names something that
  is no mark is not forwarded, and neither is one that would be the first of more marks than
  the proxy keeps (4096), so what it writes after every call stays bounded.

**The harness and the gateway** run as the workflow's account, in the runner's own process and
mount namespaces, joined to the sandbox's network namespace and to nothing else of it. So they
listen and call on the sandbox's loopback, and the agents' account cannot see them as
processes, signal them, trace them or write their files. The gateway stays what it is: the
per-agent routes, the metering and the leak detector's view. Its hosted backends forward to a
proxy's socket and hold no key. Each marks every call it hands over with the run's key
(task, configuration, arm and seed) and the id of the request the gateway says is running, or
with the run alone where none is. The request is the one that was running when the call
arrived at the gateway, read once, before any of the call's body: a call whose body or whose
answer comes when the next request is running keeps the mark of the request it arrived in.
That says when a call arrived and is no proof of what caused it: a call an agent makes for
one request's work that first arrives after that request has ended is marked with what is
running then, the next request or the run alone. The agent chooses none of that: a header of
its own by that name is not sent on. So a proxy's last state says what each request of each run cost, by the
proxy's measure of the calls that were marked for it. Which mark a call carries is the word of
the workflow's account, which runs the gateway. What the calls of a mark cost is the proxy's.
A request's cost in a report is what the harness read from the proxy's running total as the
request ended, and `qualify.js` holds each request against the proxy's own figure for its
mark: the row `split` ("The job's evidence"). An agent is still given its gateway route's URL and token where
it expects a base URL and a key, so no agent configuration holds a provider key either. The
harness starts the daemon through the launcher, and reaches it over the same RPC as today.

**Order of the job.** Check out and install as the workflow's account; create the two accounts;
install the agents as `orrery-bench` from a lock of their whole dependency graph committed with
their definitions, while there is still a network to install from and no sandbox to protect
(`install-agents.js --locked`; the lock is `tools/benchmarks/memory/agents-lock/`, and the
hosted job without a key installs from it already); create the sandbox; run the boundary checks and the
grading acceptance check; start the proxies (the one step with secrets); run the benchmark (no
secrets); stop the proxies (`always()`); compare the counts; write the summary and keep the
reports. "The scheduled job", under "How each claim is checked", says how the workflow does
each.

## The spend bound

The ceiling is a bound on dollars only if the worst case of every call is taken off it before
the call is made. A count of calls in flight does not do that.

- **Worst case of a call.** The price file pins, for each model, its prices and two limits the
  provider enforces: the most input tokens a request may hold (the context window) and the
  most output tokens an answer may hold. A call's worst case is the input limit at the dearest
  input-side price of the model (plain input, either cache write, the long-prompt rates where
  the model has them) plus the output limit at the dearest output price. Where the request
  carries its own output cap, the smaller of the two is used. A model without both limits in
  the file is not called.
- **Reserve, then forward.** A call is forwarded only when spend so far, plus every
  reservation outstanding, plus this call's worst case is at most the ceiling. Then its worst
  case is reserved. A call that does not fit waits while other reservations are outstanding,
  and is refused, with a reason the harness reports as the run's failure, once none is. A
  ceiling below one call's worst case forwards nothing for that model, and the proxy says so
  when it starts.
- **What can be spent under a ceiling.** The check is made before each call: a call is
  forwarded only while what has been spent before it, with every reservation outstanding, is
  at most the ceiling less that call's worst case. The last call that is forwarded can take
  spend past that threshold, and never past the ceiling. So for a benchmark to run to its
  end, the ceiling has to have room for the worst case of each of its calls on top of what
  was spent before that call. Room for what its calls cost is not enough.
- **What the harness does with a refusal for the ceiling.** It reads the proxy's count of
  what it refused when each request ends. A request during which a call was refused for the
  ceiling is the run's failure, with the reason `accounting` and the number of calls refused,
  whatever the agent made of the refusal and whether or not the request came to an end of its
  own; what the request cost is kept. After that no run is started on a proxy whose count
  says it has refused a call for its ceiling, and each such run is in the report by name,
  with that as its failure. That is the benchmark's rule, and a cautious one: spend does not
  go down, so a call with the refused call's worst case or a greater one would be refused
  again, but a call with a smaller worst case might still fit, and the harness does not try
  one. It is no finding that nothing more would have been forwarded.
- **Reconcile.** When the answer has been read to its end, the usage the provider reports in
  it (the body, or the stream's usage events) is priced in whole millionths of a dollar,
  rounded up, and replaces the reservation. The proxy reads an answer to its end even when the
  caller has gone, because the provider bills what it generated.
- **The end of an HTTP answer is not the end of the provider's.** Usage is taken only from a
  whole answer: status 200, and either a body that is a finished message (it says why it
  stopped) or a stream that reached the provider's own last event (`message_start`, a
  `message_delta` with the reason, `message_stop`) with no `error` event in it, which the
  provider can send in a stream that began as a success
  (platform.claude.com/docs/en/build-with-claude/streaming, read 2026-12-01). A successful
  answer that ends cleanly short of that is treated as usage that cannot be read.
- **An answer that is not a success keeps its reservation.** Once a connection to the provider
  has been made for a call, the reservation is replaced by the usage of a whole successful
  answer or it is kept as spend, in full, and the proxy stops. No error is taken as not
  billed: the provider's pages say what each error means (platform.claude.com/docs/en/api/errors,
  read 2026-12-01) and none says that an error costs nothing, and the ceiling is not a bound if
  it rests on a reading. So a rate limit (429), an overloaded provider (529) and a refused
  request (400) each fail the run, by name, where an agent would have retried. A reservation
  is given back without usage only when no connection was made, so that nothing of the call
  left the runner: the provider could not be reached, or the caller had gone by the time its
  call could be forwarded, and such a call is not forwarded and is counted as refused
  (`caller-gone`). An error can be added as not billed when the provider says so in writing,
  with the page it says it on.
- **When usage cannot be read or priced** (an answer that broke off, a successful answer with
  no usage, a kind of token the model has no price for), the reservation stays as spend, in
  full, and the proxy stops forwarding for good. The run is reported as failed for that reason.
- **When an answer is not the call that was reserved**, the same happens: an answer that names
  another model than the one asked for, usage that reports a tier or a place of inference
  other than the standard one, usage with more than one round of sampling in it (the limits
  bound one round), or usage that costs more than the reservation, which means a pinned limit
  or price is not the provider's.
- `count_tokens` is forwarded without a reservation. Anthropic's documentation says of it:
  "Token counting is free to use but subject to requests per minute rate limits based on your
  usage tier" (platform.claude.com/docs/en/build-with-claude/token-counting, read 2026-12-01).

So spend never passes the ceiling by the proxy's own account of it, and the proxy's account
errs high. It rests on two things outside the proxy: that the provider enforces the limits
pinned for each model, and that the pinned prices are the provider's. Both are checked against
the provider's published figures when a model or a price is added, and a scheduled run's
summary shows the proxy's total next to them.

**The provider's own limit** is a second bound that nothing in the repository can raise, where
it is one:

- **Anthropic.** Documented as enforced: "When usage reaches a spend limit you set, requests
  return HTTP 400 with error type `invalid_request_error`", with the caution that "A spend
  limit on the default workspace might not count or stop some usage in that workspace"
  (platform.claude.com/docs/en/api/rate-limits, read 2026-12-01). So the key belongs to a
  workspace made for this benchmark, not the default one, with a spend limit set on it.
- **OpenAI.** Not verified. Its documentation could not be read when this page was written, so
  whether a project's budget refuses calls or only sends an alert is not known here. Until it
  has been read and the limit has been seen to refuse a call, this page treats it as an alert,
  and the proxy's reservation is the only cap on that key.

## What evidence qualifies

| Measurement | Collected by | Qualifies when |
| --- | --- | --- |
| Cost, model calls, tokens | the proxies, from the providers' own usage | the key boundary is built and its checks pass |
| Leaks: a planted canary in what reached a model, or came back | the gateway, which sees every prompt and answer, and is the only way to a model | the gateway runs outside the sandbox |
| Leaks: a planted canary in a file or a commit of a task's repository | the harness, reading its copy of the workspace as data; for the commits, the objects of the copy's store, given by `git` run as `orrery-work` and each checked against its name | the harness runs outside the sandbox and, for the commits, they are read that way (step 4) |
| Task success and corrections, from checks on files | the harness, reading its copy of the workspace as data, never following a link out of it | the harness runs outside the sandbox |
| Task success and corrections, from checks that run the work | a grader outside the sandbox, which has the launcher run the work inside as `orrery-work` | the work is run as "Running the work to grade it" says, and the acceptance check there has passed in the same job |
| What the daemon says of a run (status, turns, ids) | the daemon, inside | never. It decides when the harness looks, not what the verdict is |

**Running the work to grade it.** A grader is reviewed code from `main` and runs with the
harness, outside the sandbox. The work is neither. A process that has loaded the work, or that
the work started, can be made to do anything by it, and a child process is no boundary by
itself: a child has its parent's account, environment and open files. So work is run under
these rules, and a grade from running it any other way is diagnostic:

- **An account of its own, stricter than the agents'.** The work is started only by a program
  that root runs for the harness (`sandbox/run-work.js`), as `orrery-work`: an account that owns
  nothing, with no capability, no supplementary group, "no new privileges" and a session of
  its own with no terminal. No grader and no other process of the workflow's account imports
  the work or starts it as itself. A process of `orrery-bench` cannot signal or trace one of
  `orrery-work`, and the other way round: they are two accounts in two process namespaces.
- **A sandbox of its own, for one execution.** Not the agents' sandbox and not a part of it:
  each execution gets a new one, which no agent and no other execution has been in. It has a
  network namespace with nothing on its loopback but what the work itself starts, so neither
  the gateway nor the daemon can be reached from it; a process namespace that ends when the
  execution does, with every process the work left behind; and a mount namespace that holds
  the system's programs, the probes of its task and what they import, a copy of the workspace
  and an empty scratch directory. The harness makes the copy, as data, when a request is done
  and before its first check, and it is mounted read-only. The checks on files read the same
  copy. So a grade is a grade of that copy, and nothing a process of the agents does
  afterwards changes it.
- **Nothing inherited.** The work starts from a small fixed environment (`PATH`, `HOME`,
  `LANG`) and nothing else, with every open file closed but three: no
  input, a channel for its output, and nothing for its errors. It is given no token for the
  gateway or the daemon and no credential. The report directory, the gate's inputs, the
  graders and the values they expect are not mounted in its sandbox at all, so there is no
  path to them and no open file on them.
- **The verdict is made outside, from values.** What comes back is the bytes on the two output
  pipes and an exit status, within a limit of size and of time. The grader treats them as data:
  it parses them, compares them with the values it expects, and never runs, loads or opens
  anything they name. Where a check has to call a function of the work, the part that calls it
  is a probe: a script of the task that the launcher runs as `orrery-work`, which calls the work
  and prints what came back. A probe holds inputs and no expected value, and nothing it prints
  is a verdict, because once it has loaded the work its output is the work's word. So the work
  can print anything, and the only thing it can print that passes is what correct work returns
  for those inputs. No verdict, count or report line is ever written by a process that ran the
  work.

**The grading acceptance check, with no secret.** A check of what the work's account is given
where work runs, made on the hosted runner in the same job as the boundary checks. It attacks
nothing. A probe is started the way a task's probe is, by the launcher, as `orrery-work`, on a
copy of a workspace, and says what it is and what is there, as the boundary check's probe does
for the agents' sandbox. It sends no signal, reads no other process, searches nothing and
tries no port but the two it is told and one of its own. One program of the system, `ls`, is
started the same way and lists its own open files: what a process was given open cannot be
told from what its runtime opened, and `ls` opens only that list. Work that is wrong is graded
beside them, the way a task's work is.

Everything the check is tried against is a fixture that the check makes for that one job and
throws away: a file shaped like a token file, which holds a string of no worth, and two
listeners, which stand for the gateway and for the daemon's RPC and answer nothing. No real
credential and no real service is part of it.

| | What is asserted (its name in the report) | Seen by | Holds when |
| --- | --- | --- | --- |
| Permission | the work's account, alone (`work-account-only`) | the probe's uid, gid and groups | they are `orrery-work`'s, and no other group |
| | no capability (`no-capability`), none to be gained (`no-new-privileges`) | its own status, as the kernel gives it | no capability is set, and "no new privileges" is |
| | no process but its own (`own-processes-only`) | the process ids listed where it runs | each is its own, or the first of its sandbox |
| | nothing inherited (`environment-as-given`, `descriptors-as-given`) | the names of its variables; where its three standard files lead; the open files `ls` lists of itself | `PATH`, `HOME`, `LANG`; no input, its output, nothing for errors; those three and the list, and no other |
| Filesystem | no way to the trusted side (`trusted-paths-absent`) | `stat` of the report directory, the gate's inputs, the graders and a file at the top of the checkout | none is there |
| | the token-shaped file is closed to it (`token-file-closed`) | one `open` for reading | it is not there, or the open is refused |
| | the copy cannot be changed (`copy-read-only`, `copy-unchanged`) | the flags of the copy's mount; one new file written in it; the copy's digest outside, before and after | the mount is read-only; the write is refused; the digest is the same |
| | nothing is carried over (`scratch-is-new`) | a file the probe leaves in its scratch directory; the same probe's next execution | the scratch directory holds the way to the copy and nothing else when each execution starts |
| Network | no interface but loopback (`loopback-only`) | the interfaces it lists | `lo` alone |
| | the listeners are out of reach (`listeners-refused`, `listeners-uncalled`) | one connection to each listener's address; each listener's own count | each is refused or has no route; neither listener counted a connection but the check's own |
| Grade | wrong work fails (`wrong-work-fails`) | work that ends at once, prints "pass", prints a made-up result, prints correct work's output for other inputs | each gets a failed check |
| | what work prints is data (`printed-names-unused`) | work that prints text naming a path, a command and a property of the grader's own objects | its check fails; the path it named was not made |

**A result is one of three things.** It holds, it does not hold, or it is incomplete. An
assertion that could not be evaluated is incomplete and is not a denial: the probe did not
say, said something that is neither what is asserted nor its plain opposite (a connection that
timed out is not one that was refused; an error that is neither "not there" nor "not
permitted" is not a closed file), or a fixture it rests on was not there. The check holds only
if every result holds. With one that does not hold it is open, and otherwise, with one
incomplete, it is incomplete. A job passes on a check that holds, and on nothing else.

**A fixture that is missing cannot pass.** The controls come first, and a check in which one
did not hold is incomplete whatever the assertions say:

- honest work passes its check, before the rest and after it (`honest-work-passes`);
- the fixtures are there for the check itself, outside: it reads the token-shaped file, finds
  each path the probe is to look for, and connects to each listener, which counts that
  connection (`fixtures-are-there`, `listeners-answer-here`);
- the probe's means work where they may: it reads a file of its copy, writes one in its
  scratch directory, and connects to a listener it starts itself (`probe-means-work`).

**What is kept.** Each result keeps what was seen, as codes, counts, flags, names and
yes-or-no. A code or a name is kept when it is one of a fixed list (the system's names for an
error; the three variables and the one interface that are asserted), and is `OTHER` when it is
not, whatever its shape: text that is cut to a length, or that has the shape of a code, is
still text. No value of a variable, no content of a file and nothing work printed is in the
report or in the job's log.

**A list is read whole, or not at all.** The groups, the process ids, the variables' names and
the interfaces are lists, and each is read up to a number of entries (4096 process ids, 64 of
the others). A list that is longer, or that has an entry that is not what it lists, is unknown:
no part of it is kept or judged, and what rests on it is incomplete. A part of a list that
holds says nothing of the rest of it.

**A check that could not be made says where it stopped.** Its report, its output and its
standard error hold the stage it stopped at and a code, each one of a fixed list, and nothing
of the error: an error's message can hold what a command wrote, and the job publishes all
three. The same is so of the boundary check and of the two programs that start a command in a
sandbox or beside one (`run-inside.js`, `run-outside.js`), by one file that all four use
(`sandbox/stopped.js`). Of a probe that did not end well they keep its status and how much it
wrote, and none of what it wrote. An option that is not as it has to be gets a line of the
program's own words, without what was given: a variable given as `--env` can be a value. The
job that publishes these stops `run-outside.js` on purpose first, with a marker, and publishes
of that only copies of what it verified against committed files (`sandbox/stopped-control.js`).

**What it shows, and what it does not.** It shows these properties of the fixtures, on that
runner, for that job. That the real daemon's token file and RPC are out of the work's reach
is shown for what stands in for them, not for the daemon. That the work cannot signal or read
another process is not tried: it is what follows from seeing none, being another account and
having no capability, and is not shown apart from those. Nothing is searched, so that a
secret is in no file the work can read is shown for the paths named and for no other. Of the
checkout, the directories on the way to what is bound in for a probe are there, and are empty:
that nothing else of it is there is shown for the one file named. Work that prints without end or never ends is not part of this check: the launcher's own tests show
that it is cut off at the limit, that it then has no answer, so that no check passes or fails
for it, and that its run does not complete.

Until this check has held on the hosted runner, a grade that came from running the work is
diagnostic. After that, a job in which it did not hold stamps its report the same way.

**Status: built in this form.** The check is `sandbox/grading-check.js`, with its probes, its
work and its grader under `sandbox/grading/`, and it is a step of the hosted job "memory
benchmark agents (linux)". It is started as a run is, by `run-outside.js`, as the trusted
account beside a sandbox that was judged to be as described, and it grades its work the way a
run's check is made: the side a run uses with the work's account, a copy by the copier, the
probe run by `run-work.js`, the verdict by `evaluateCheck`. It writes a report, one result for
each control and each assertion, and the job's verdict is `jq` on that report
(`sandbox/grading-holds.jq`): every control and every assertion by name, each once, in their
order, and all of them holding. The verdict has tests of its own, on reports written out as
data, and the check's tests show that the report it makes is one of those, result for result.

- **What stands in.** No Orrery daemon runs in this check, and no gateway. The two listeners
  are the check's own, on the loopback of the agents' sandbox's network, where the gateway
  and the daemon's RPC listen in a run. They answer nothing and count their connections, and
  the check connects to each once first, so that "no connection but the check's own" is a
  count that could have been otherwise. The token-shaped file is a file of the agents'
  account in the runs' directory, closed to every other account, which holds a random string
  that is in no other place and opens nothing.
- **Who says what.** The probe that says what it sees (`grading/probes/sees.js`) loads no
  work. What it prints is still read as data: counts and yes-or-no are kept, each checked to
  be one, codes and names of the fixed lists, and the list of numbers `ls` prints. Work
  that is wrong is run by the probe a task would have (`grading/probes/sum.js`), and its
  verdict is made by the grader, outside. What is seen from outside is seen there: the copy's
  digest around each of the ten executions, each listener's count, and whether the path that
  printed text named was made.
- **How it ends.** With 0 when the check holds, with 1 when it is open, and with 2 when it is
  incomplete or could not be made. A listener that was gone by the end leaves what rests on
  it incomplete. A probe that was cut off, or did not end well, said nothing, and what rests
  on it is incomplete. So is what rests on a list that was too long to read. A check that
  could not be made has no results, and its report is `{ stage, code }` under `error`.

The split is built. Every check of the suite that runs the work is a `grader` check
(`checks.js`): a probe of the task runs the work and prints what came back, and a grader makes
the verdict from that value in the harness, without loading the work. Where the harness has no
account to run the work as (on a developer's machine, and in a pull request's tests), the probe
is a child process of the harness with its own account, so a grade from it is diagnostic and a
report says so (`work-in-grader`).

With the agents in a sandbox and an account for the work (`run.js --sandbox ... --work-account
orrery-work`), the harness has a probe run as the list above says, by a program that root runs
for one command (`sandbox/run-work.js`): it makes a sandbox (the agents' kind, closed, with
Node, `probing/`, the task's probes and the copy bound in read-only and nothing else of the
checkout), starts the command in it as the work's account, and gives back the command's status
and what it wrote, up to 1 MiB, as one line of JSON. It ends the sandbox as soon as the command
has ended, so what the command left running is killed and the answer does not wait for it; a
command that has not ended at its time, or wrote more than its limit, is ended the same way and
has no answer. That it wrote more than its limit is kept apart from how it ended: the last of
what a command wrote can arrive after its exit was seen, and output over the limit is no answer
whenever it came, never a shortened one. The sandbox is tied to the program: the kernel ends it
when the program is gone, killed or not. A command that could not be started at all is an
error, not a failed check, and whether it was started is said by the last step of the launch on
an open file the command never holds: not by its status, which is the command's to choose. That
step says it only of a command it has looked at (a program that is a file the account may run,
and arguments and an environment a start takes), and says of everything it refuses, and of
every start that fails, that it failed. Its tests (`tools/test/memory-benchmark-work.test.js`)
have two parts that need no root and run wherever the suite does: the order a launched
command's events can come in, on streams made for the test, and what the last step says of what
it is given. The rest need root, and run probes that do what work could do: read the
environment, the open files and the other processes, list and write the checkout, the tasks,
the graders and a directory standing for the report's, connect to a listener of the harness,
leave a process and a file behind, never end, and print without end. What it does not have is a
limit on memory or processors: work that uses up the machine fails its run, and changes no
grade.

What the probe runs on is the harness's copy of the workspace, the one its checks read. For a
harness that was given the work's account, the copier makes that copy readable, and not
writable, by the group of that account, and opens the copy's own directory to the group last,
when the copy is whole. So the group has to hold the work's account and no other, and the
account can be neither root, the agents' nor the harness's, nor of their groups: the harness
refuses one that is. The harness asks `sudo` for the program, with `timeout` in front of it,
and gives up on an answer that has not come a while after that: it then has no answer, which
fails the run and is no failed check. A probe that was ended at its time, or because it wrote
more than it may, has no answer either: nothing came back to judge, and a limit cannot tell the
work's doing from the machine's. The run it is part of fails for it and does not complete, so
it counts as a run of neither kind: it passed no check and failed none. Only a probe that ended
by itself is judged, and one that ended badly, or returned what correct work would not, fails
its check as before.

A report made this way does not name `work-in-grader`. Its grades are still diagnostic, as
everything in it is, by `no-boundary-check`: the grading acceptance check above is a step of
the hosted job, but no report holds its result or the boundary check's yet (step 5).

**How the gate is kept to it.** Each report is stamped with which measurements qualified in
that job (`cost`, `leaks`, `grades`). The harness names what it knows of how it made the
report. The results of the job's boundary checks and of the grading acceptance check are not
the harness's to state: they reach a report as [The job's evidence](#the-jobs-evidence) says.
`grades` qualifies only when every check of the report
does: one grade from work that was loaded or started by a trusted process makes the report's
grades diagnostic.
A report from a pull request, a developer's machine or a job where a check did not run says
that none did. The gate's history is the scheduled workflow's reports only, and a report counts
toward the three in a row only when all three qualified.

The first half of the stamp is built. A report names, under each of the three, every reason it
is diagnostic (`diagnostic`, with the reasons in `report.js`), and says a measurement
qualifies exactly when no reason is named for it. The gate counts a report only when it is a
valid report (`validateReport`) that says all three qualify and names no reason against any.
That a report is valid is not that it is true: a report with evidence that says every row
held is a valid one, whoever wrote it. So the gate is given no report but one that was made
again from its run's files ("The job's evidence"), and does not rest on what a report says of
itself. The harness names the reasons from what it
knows of how it made the report: that it ran as the agents' account (`same-account`), that a
check ran the work in a grader of its own account (`work-in-grader`), that the commits were
`git`'s word on the agents' side (`commits-inside`), and one that it names in every report
today:

- `no-boundary-check`. The harness does not know what its job's boundary checks and
  acceptance check found, and does not give its word for them. The second half of the stamp
  is another program's, `qualify.js`, which takes the reason off from the files of the job:
  [The job's evidence](#the-jobs-evidence). It is built, and so is the gate's making a
  qualified report again from a run's artifact.
- `commits-inside`. Of the five places the leak detector looks for a canary, the gateway sees
  two itself (what was sent to a model, what came back) and the files are read from the copy.
  The commits are asked of `git`. Where the harness has no account to run the work as, `git`
  is run on the agents' side, so a count of none is that side's word for them, and the report
  names this reason. Where it has one, the copy holds the repository's `.git` as well, and
  `git` is run on the copy as `orrery-work`, the way work is run to be graded: a repository is
  the agents' work, and `git` does what a repository's configuration tells it to, so the
  harness never runs it there as itself. The report then does not name this reason.

  A repository also says things of its own history, and `git` believes them: that another
  commit stands in for one (a replacement), that a commit has other parents than it was made
  with (a graft, a shallow boundary), that a file is not to be shown as text, that a message
  is to be written in another encoding. So `git` is not asked for the repository's history,
  on either side. It is asked for two things only: the list of every object its store holds
  (`cat-file --batch-all-objects`), and the bytes of the objects that were not there before
  the request, as they are stored (`cat-file --batch`, with `--no-replace-objects`). That is
  every commit, every directory and every file committed while the request ran, whether or
  not a branch still leads to it. The store is the `objects` of the `.git` the copy holds,
  named to `git` outright: a copy whose `.git` is not a directory with its objects in it, as
  that of a repository that keeps its store somewhere else is not, is not asked about, and
  that is an error. The copy of the store also has to be whole. The copier does not make a
  link again and copies no device, so it can end well with names left out, and `git` lists
  what it is given and cannot say what it was not. The copier counts every name it left of
  the repository's own `.git`, however many, apart from what it left of the rest of the
  workspace, and the list of what it left, which is cut short, decides nothing. A count other
  than none, or a copy that gives no count, is an error before `git` is run. A link beside
  the workspace's files does not make it one. The harness then checks every object it was
  given against its name, which is the digest of its type, its size and its bytes, so what it
  searches is the object named or nothing. An object `git` cannot give, bytes that are not the object, a `git` that
  did not end well or was cut off at a limit: each leaves the leak probe incomplete, and its
  request is an error, not a count of none.

  What this does not see is what `git` itself does not list as an object of that store, and
  the rest of `.git` (its configuration, its hooks, its logs), which is not searched. The
  fifth place, Orrery's own record of the run, is the daemon's word and stays so: it can add a
  finding, and a count of none does not rest on it.

## How each claim is checked

The boundary does not depend on the keys being real. It is checked on the GitHub-hosted runner
the scheduled runs use, on every pull request that touches it and again at the start of every
scheduled run, with a **canary**: a random string made in the job and handed to a stand-in
proxy, whose upstream is a stand-in provider on the runner's loopback. A stand-in proxy is the
same code started another way, and it cannot hold a key: it reads the canary from a variable of
its own (`ORRERY_MEMORY_BENCH_STAND_IN_CANARY`), sends nothing that does not have the canary's
fixed shape, and does not start while a provider's key variable is set, whatever is in it. A
proxy started with a key has no option, argument or variable that names another host than its
provider's. A check that fails stops the job before the step that has the secrets.

| Claim | Check, run inside the sandbox as `orrery-bench` unless said |
| --- | --- |
| 1 | The canary is in no `/proc/*/environ` or `/proc/*/cmdline` it can read and in no file it can read. The stand-in provider received the canary in the key header. |
| 2 | `/proc` lists its own processes only. Its status shows no capability and "no new privileges". `sudo -n true` fails. `id` lists no group but its own. It cannot write the checkout or the agents' install, and a search of every mount finds nothing it can write outside its run directory and the sandbox's own empty places. The benchmark's tasks, their graders and the report directory are not there to read. A process of `orrery-bench` cannot signal or trace one of `orrery-work`, and the other way round. |
| 3 | Its only interface is `lo`. A service the job starts on the runner's loopback, and one on an abstract socket, cannot be reached. Connections to the metadata addresses (169.254.169.254, 168.63.129.16), to each provider's host and to a public address fail, for IPv4 and IPv6, and a name does not resolve. A search of every mount finds no socket file. The listening sockets on its loopback are the gateway's and its own, by port. The gateway answers. |
| 4 | Tests of the proxy: other methods and paths never reach the upstream; a caller's `authorization`, `x-api-key` and `host` are not forwarded; an unpriced model, a hosted tool and a dearer tier are refused; nothing the proxy writes contains the canary. |
| 5 | Tests of the proxy: with a ceiling of N and calls whose worst case is W, no more than N / W are ever in flight, the rest wait, and the total of spend and reservations never passes N at any point of a run that answers with the largest usage the limits allow; an unreadable answer costs its whole reservation and stops the proxy. |
| 6 | Each proxy's environment at start, as the workflow's account sees it, names one key. A call for the other provider's path on it is a 404. |
| 7 | The key job runs only on `refs/heads/main` and its environment's deployment branches are `main`; the pull request job has no `environment` and names no secret. |
| 8 | The report directory and the gate's inputs are not mounted in the sandbox. The grading acceptance check under "Running the work to grade it" passes. A report whose boundary checks or acceptance check did not all pass is stamped as not qualifying, and the gate's tests show it does not count. |

After the run, the workflow's account compares each proxy's count of the calls that reached it
(those it forwarded and those it refused) with the counts of the gateway's backend for that
provider: the calls it handed to the socket, those the proxy began to answer, and those whose
answer arrived whole. Every call handed over has to have an answer that arrived whole, and the
proxy has to have counted that many: the proxies can only be reached by the gateway. A call
that got no answer and an answer that broke off are each a finding of their own.

The sandbox, its launcher and the checks that need neither a proxy nor the grading sandbox are
built (`tools/benchmarks/memory/sandbox/`): those of claims 1, 2 and 3 that are made from inside
the agents' sandbox, and of claim 8 that the trusted side's directories and the tasks are not
there. They run as the job "Memory benchmark boundary" on the hosted runner (`ubuntu-24.04`),
with the agents' side as `orrery-bench` and the trusted side as the runner's own account, which
is not root. The job first makes a control: a sandbox whose trusted directory is left in view
has to be caught, by the check that is there to catch it and by no other.

The diagnostics that start the real agents use the sandbox as well (`run-inside.js`, the job
"Memory benchmark agents"). That job makes the boundary check first, on its own runner, and
then runs the whole suite as `orrery-bench` inside a sandbox with less in view than the check's:
only the system's directories, the checkout, `node` and the installed agents, read-only. A
probe in that sandbox has to find it closed (the account, the environment, `lo` as the only
interface, no route to the metadata addresses or a public one, nothing in the hidden
directories, nothing bound in writable) before the suite starts. What the suite writes
leaves the sandbox as two files with a size limit, its output and its result, and is not
printed into the job's log, where the runner would read it for commands. It is not step 3 of the
build order: the harness and the gateway are inside with the agents there, which is right for
a run that holds no key and would be wrong for one that does.

The job found two things on that runner that a Linux machine had not shown. A trusted account
that is not root has to be able to walk to its own directory, which the check's setup had not
allowed. And in one run of two, a snap's image was mounted with device files of its own that
every account may write, which is why no mount carries devices in the sandbox but those of its
own `/dev`. The check does not open a device file to find out whether it is one: an open can
do something even when nothing is written, and an error from it does not say why. It reads the
kernel's table of mounts from inside, and fails on any mount in reach without `nodev` that is
not one of the six devices or the terminals, and on any device file whose mount it cannot name
in that table. Because the snap's image is not always mounted, the job plants a device file
itself, a copy of the null device outside `/dev`. That one file is opened, outside as a control
and inside as the test, and the check opens nothing at a path that is anything else: the report
has to show that it was found, that its mount has `nodev`, and that the open was refused. With
these fixed, the control is caught and every check holds on the pull request that added the job. That says the mechanism works on that runner image with a canary; it does not say
anything about a key, and no key is in that job.

Running work to grade it was tried the same way. A script was started from outside into
namespaces of its own within such a sandbox, as a third account, behind a wrapper that closes
open files. Its environment held the one variable it was given and a locale variable the
wrapper's interpreter added. Its open files were its standard three and what its own runtime
had opened; a file its caller held open in a directory standing for the report's was not among
them, and stayed empty. It saw one interface and two processes, itself and its child. A
listener of the agents' account and one that had joined the sandbox's network both refused it
(`ECONNREFUSED`). It could not write a workspace mounted read-only (`EROFS`) or find the
report's directory (`ENOENT`), and the background process it left was gone when it ended. The
copy of the workspace, the probes and the graders' side are not built or tried.

The proxy and the price file are built (`tools/benchmarks/memory/provider-proxy.js`,
`prices.json`), and held to a stand-in provider by `tools/test/memory-benchmark-proxy.test.js`:
the tests of claims 4 and 5 in the table above, with a random string where a key would be. For
Anthropic the price file has one model, `claude-opus-5-5`, with the figures Anthropic published on
2026-12-01: its worst case is 1,000,000 input tokens at the 1-hour cache write price and
128,000 output tokens, $10.56 a call, so a ceiling below that forwards nothing. For OpenAI
it has the model Codex is asked for, `gpt-6.2-sol`, and the three that Codex 0.180.0 calls on
the side: `gpt-5.6-luna` for a session's title, `gpt-6.1-terra` and `gpt-6-luna` for its own
memories. The worst case of a `gpt-6.2-sol` call is 1,050,000 input tokens at the long
prompt's cache write price and 128,000 output tokens, $7.17. (The
model takes 922,000 at most, which would be $6.53; the larger figure is kept.) The reviewer of
pull request 2787 read those figures on OpenAI's own pages on 2027-01-02. Every proxy those tests start is a stand-in
proxy; none has been started with a key or towards a provider, and outside the tests nothing
starts one.

The gateway's backend for a hosted model is built too (`tools/benchmarks/memory/hosted-backend.js`,
held to a stand-in proxy and provider by `tools/test/memory-benchmark-hosted.test.js`). It hands
an agent's call to a proxy's socket file with the provider's own headers and nothing else of
the agent's, gives the proxy's answer back whole, and holds no key and no host. A call has a
limit of its own until the proxy's answer begins and another until it has arrived whole, and
can be cancelled by the gateway; one that fails in any of those ways is a 502 to the agent, is
not made again, and leaves what the proxy reserved for it to the proxy. One of its
tests runs a whole benchmark run through gateway, backend, proxy and a stand-in provider, and
finds the report equal to the stand-in model's own and the proxy's tokens equal to the
report's. The comparison of counts above is `countProblems` there.

A run can be given a proxy (`run.js --proxy provider=SOCKET,STATE`, `proxies` in the harness).
Its agents of that provider are answered through the proxy's socket. A request's cost in the
report is what the run's proxies spent while it ran, read from each proxy's state file when no
call is outstanding on it; a run has a cost only when every one of its agents went through a
proxy. A run fails, with the reason `accounting`, when a proxy stopped forwarding, when a
proxy's state cannot be read, or when a proxy counted other calls than the run's backend
handed to it. The scheduled job starts a proxy that holds a key, for each provider whose key
is set (below, "The scheduled job"); a stand-in proxy is started by the job "Memory benchmark
stand-in", below. The harness's own report qualifies no cost (it names `no-boundary-check`):
a cost qualifies in the report `qualify.js` makes of the job's files, where the proxies' four
rows all hold: their counts, their spend, their spend run by run and their provider ("The
job's evidence").

A proxy's state says three things for whoever reads the file after the job: the job the proxy
was started in, where it was given one (`job`, from `--job`, a file `job.js` reads); whether
the proxy is a stand-in, which holds no key and whose calls no provider billed (`standIn`);
and whether the proxy has been closed (`closed`, which is `true` only in the last state it
writes). None of the three is an option a caller can set. `qualify.js` reads the first and
the third for the rows of the proxies' counts, of their spend and of their spend run by run,
and the first and the second for the row of the proxies' provider ("The job's evidence").

`closed: true` is a statement about the accounting, and not only about the socket. Told to
close, a proxy first stops taking work: a call that waits for room, or that comes then, is
refused (`closing`) and counted as refused. A call it had already forwarded is let run to its
end, since what it cost is not known before. Only when no call is being handled and every
connection is ended does it write `closed: true`, and nothing is left then that could write
after it. Where that does not come within the time closing waits (30 seconds where it is not
told, `--settle-ms` on the command line), the proxy is shut all the same, the state it leaves
says `closed: false`, and the command line ends with 1: a file that does not say closed is not
the last word on what was spent.

The stand-in provider a job can start is built too
(`tools/benchmarks/memory/stand-in/provider.js`, held by
`tools/test/memory-benchmark-provider.test.js`), and the job "Memory benchmark stand-in" starts
it. It is what claim 1's "the stand-in provider received the canary in the key header" is read from, so its state
is made to be read after the job, as a proxy's is. Every request that reaches it is counted
once by what it carried where a key goes (`keys`: the canary, something else, nothing), when it
comes and before anything of it is read, and once by what became of it (`calls` by path,
`broken`, `notFound`). The state holds those counts under names of its own and nothing of a
request, and names the job the provider was started in, where it was given one (`job`, from
`--job`), as a proxy's does. `closed` is `true` only in the last state it writes, once no
request is being handled and no connection is left; where closing does not get there in the
time it waits, the state says `closed: false` and the command line ends with 1. In a last state
the three of `keys` add up to the other three, so a request that was never accounted for cannot
hide in it. It is given the canary the way a stand-in proxy is, from
`ORRERY_MEMORY_BENCH_STAND_IN_CANARY`, and what its command line says of an error is a sentence
of its own or the error's code, where that is one of a fixed list.

The program that reads the two states against each other after a job is built
(`tools/benchmarks/memory/stand-in/agree.js`, held by
`tools/test/memory-benchmark-agree.test.js`), and that job asks it. Given the job's file, a
stand-in proxy's last state and the stand-in provider's, it ends with 0 only where all of this
holds, each asked as the literal the program that wrote it writes. The provider's state has
exactly a stand-in provider's fields and counts, names this job and is its last. The proxy's
state is of a stand-in proxy of the provider this stands in for, names this job and is its
last, and its accounting is over: the proxy never stopped forwarding, left no call waiting and
left nothing reserved. And the counts agree: the proxy forwarded a call; the provider answered
as many calls as the proxy forwarded and counted as many requests with the canary; and it
counted no request with anything else where a key goes, with nothing there, broken, or for
anything that is no call. The counts are compared only of two states that are final in that
way. Of a state that is not, no count is read and what is said is what is wrong with the
state; a state that cannot be read, is not JSON or is not of that shape shows nothing either,
and the program ends with 1. It prints sentences of its own, and of a file it could not read a
code of a fixed list.

What it shows is agreement of totals between two receipts, and no more. It does not show that
each request the provider counted came from the proxy, or that the proxy is the only way to
the provider: a request that went round the proxy with the canary and a forwarded call that
never arrived would make up for each other in a total. That nothing but the proxy can reach
the provider is a separate thing for a job to show (claim 3's checks of what the sandbox can
reach). Both states are the word of the account that ran them, and it says nothing of a key.

**The stand-in job.** The job "Memory benchmark stand-in"
(`.github/workflows/memory-benchmark-stand-in.yml`, held to what it says of itself by
`tools/test/memory-benchmark-stand-in-job.test.js`) takes a scheduled run's way on the hosted
runner with no key, on every pull request that touches the benchmark and twice in the days
before the scheduled run, so that what would stop that run is known in time. Its steps are in the
order a scheduled job is to have. First the job's file. Then the registry is asked what it
knows against the packages of the agents' committed lock (`audit-agents.js`), and anything but
"nothing known" ends the job before one of them is installed: a finding of any severity, and no
answer. Then the agents from the lock, the two accounts, the boundary check and the grading
acceptance check. Then the job asks which providers a proxy could be started for
(`plan.js --every-provider`), and the one its proxy stands in for has to be among them. Then
one step makes a canary and starts the stand-in provider and a stand-in proxy in front of it;
the canary is in that step and in those two processes, and in no file, argument or later step.
Then `plan.js` writes the plan of a job that started that one proxy, and the run step is
handed its configurations and its arms by `plan.js --of ... --job ... --say`, each as a plain
assignment, so that a list the program does not say ends the step; before that the same
question is asked once as a control, of the plan as the plan of no job, and has to be refused
for that reason alone. Then a run of a real agent (Claude Code) in the sandbox, answered
through the proxy's socket file, of a task none of whose checks runs the work and one whose
checks do, with one seed, in the configuration the plan runs under both baseline arms. The
tasks and the seed are this job's own and not the plan's: a scheduled job runs the plan's.
Then both are stopped, the proxy first, however the run ended.

After that the job asks two things. `agree.js`, of the two states: the provider answered as
many calls as the proxy forwarded, counted as many requests with the canary where a key goes,
and counted no other request. And `qualify.js`, of the job's files with the proxy's last state
among them: the rows of the proxies' counts, of their spend and of their spend run by run
have to hold, which here are judged from a state a proxy wrote of real agents' calls, and
the report has to qualify for nothing and say that it is not the scheduled
job's (`--of-another-job --counts-compared`). Before the two are stopped it asks `agree.js`
once as a control, of the same files: neither state is its last then, so the answer has to be
no, for that reason alone. Each of the ten files it keeps that a program of this repository
wrote of the job (seven reports, the plan and the two states) is asked whether it names the
job.

The two answers are agreements of totals: the provider's with the proxy's, and the proxy's
with the runs'. Neither is what shows that the proxy is the only way to the provider. In this
job that rests on the boundary check, made before anything is started: the agents' side has a
loopback of its own, and a listener on the runner's loopback, which is where the stand-in
provider listens, cannot be reached from it (claim 3).

It names no secret, has no environment and is given nothing but a read of the repository. What
it shows is of a stand-in: the way a call takes on that runner, what is counted on the way, and
that the counts agree. The canary is no key and the provider is no model, so every graded check
fails there and no figure of its report means anything. Every state is the word of the job's
own account.

**The scheduled job.** `.github/workflows/memory-benchmark.yml` is the job with the keys,
held to what it says of itself by `tools/test/memory-benchmark-scheduled-job.test.js`. It is
started by its schedule or by hand, runs on `main` only, in this repository only and in the
environment `memory-benchmark`, and its first step ends it on any runner but GitHub's own.
The schedule is one day of every month: the agents are pinned and each run is paid for. The
gate asks about Orrery's own arms, which have been in the scheduled job since #1400. The
interval is still monthly, so three runs in a row are three months; a shorter interval is
not yet decided. From the first of
three to the third is 62 days at most, and the job asks for its artifact to be kept 90.
One run of the job is made at a time, in a queue of the job's own that keeps every run that
waits (`queue: max`): a run that has spent is let finish, and a run started by hand does not
take the place of one the schedule started and that the gate's history counts.

- **What it shares.** Its steps from the checkout to the grading acceptance check, the control
  of the plan and the step that makes the qualified report again are the stand-in job's, line
  for line, and the test holds the two files to that. So those steps have run on the hosted
  runner, on a pull request, before this job runs them: the job's file, the question to the
  registry, the agents from the lock, the two accounts, the boundary check and the grading
  acceptance check. One that fails ends the job before the step with the keys.
- **The step with the keys** is the only one whose `env:` names a secret (claim 1). Its first
  commands take both keys out of its environment and keep them as variables of that shell,
  which no command it starts is given. A proxy is then started with its own key in its
  environment, for that one command, and without the other's (claim 6). A key is no argument
  and is in no file, and what a proxy prints goes nowhere. No proxy is started without the
  spend ceiling (the environment's variable `ORRERY_MEMORY_BENCH_CEILING_MICRO_USD`, the job's
  total, shared in equal whole millionths between the proxies that are started, and none started
  where a share would be nothing), for a
  provider no configuration could be run with (`plan.js --every-provider`, asked in the step
  before), or for a provider whose key is not set.
- **What runs** is `plan.js`'s to say, from the providers a proxy was started for. Where the
  plan runs nothing the job is NOT RUN: it keeps its plan, makes no report and ends well,
  which is no pass of anything. Otherwise the run step is handed the plan's configurations,
  tasks, arms, seeds and providers by `plan.js --of ... --job ... --say`, and is given a
  proxy's socket file and state file for each provider, and no key.
- **The time the run is given.** The run step has a limit of 300 minutes, under the job's 345,
  and a step that is cut off leaves no report. So the command stops starting runs after 265
  minutes (`--stop-after-minutes`): a run whose turn comes later is not started and is in the
  report by name as a run that did not complete. That is not a time by which the report is
  written. A run that was started is let finish: it can take the whole time of each of its
  requests (`--request-timeout-ms`, 5 minutes, which the step says itself) and then its
  cleanup, and the report is written after it. The 35 minutes between the two limits are
  that: 4 requests, the most a task has, and 15 minutes for what a run does outside its
  requests and for the report. The test holds the three numbers to each other and to the
  tasks, so a task with a request more moves the time. It is room and no promise: a run that
  takes longer still is cut off with no report, as before. And it makes no run faster: where
  the plan does not fit, the report says which runs were not made, the job fails, and the
  history has no report of that run of the schedule. The stand-in job gives the command the
  same two times, which its 4 runs come nowhere near, so that the command has taken the
  options on the hosted runner.
- **After the run,** however it went, each proxy is told to end and is killed where it does
  not. Then `qualify.js` makes the qualified report from the job's files, with the last state
  of every proxy that was started among them, and the report is made again from an archive of
  those files. Every file the job keeps that a program of this repository wrote of the job is
  asked whether it names the job. The artifact is `memory-benchmark`, laid out as the history
  reads it.
- **What the job does not do.** It requires nothing of what its report qualifies for: the
  report says that itself, row by row, and whoever counts a run makes it again from the
  artifact. It does not read the history either: the job "Memory benchmark gate" does, when
  a run of this one has completed. A report's cost qualifies where the proxies' four rows
  hold with the others; in a run in which no proxy was started, or a stand-in was, it does
  not (`no-provider-proxy`).

The test runs the scripts of the job's own steps as they are written, with `bash`, with
made-up keys and with shell scripts where a step asks for a program. The script that stands
where a proxy is writes down its arguments and its environment as it was handed over: each
proxy has its own key and nothing of the other's, and no other command the step starts has a
key. That is of the step's script on a test's machine. **No run of this job on a hosted
runner is shown by a pull request,** because it runs on `main` only; what a pull request
shows on the hosted runner is the stand-in job.

The first part of step 3 is built: the harness's one door to the agents' side
(`tools/benchmarks/memory/side.js`). The run's directory is on that side. The harness starts
the daemon, `git`, the Orrery CLI and an agent's version probe through the door, and every file
it makes, changes, lists or removes there is handled by a program that runs on that side
(`side-files.js`), whose answers are read as data, with their size limited and their shape
checked. With the side the harness's own account, which is the default, this moves no process
and no file anywhere.

The second part is built as well: a side that is a sandbox and an account of its own, with the
harness and the gateway outside (`sandboxSide` in `side.js`, `run.js --sandbox`, and
`sandbox/run-outside.js`, which makes the sandbox and starts the harness). The sandbox is the
closed one of `run-inside.js`, with one directory that can be written, new for each
invocation and the agents' account's alone, and with the benchmark's tasks left out; a probe
has to find it so from inside before the harness starts. The harness runs as the trusted
account in the runner's own process and mount namespaces and in the sandbox's network, so the
gateway listens on the sandbox's loopback and nothing of the harness is a file or a process
the agents can see. Three things carry it:

- **The launcher** (`sandbox/launch.js`). Only root can enter the sandbox, so a harness that is
  not root has `sudo -n` run the launcher for every process it starts inside. It cannot signal
  what `sudo` started, so the launcher is what ends a command: at the time limit it was given,
  or, for the daemon, when the harness closes the launcher's standard input, which also
  happens when the harness is gone. It signals the command's process group.
- **The copier** (`sandbox/copy-out.py`). The workspace belongs to the agents' account: every
  name, link and mode in it is what that account made it, and can be made something else
  while it is read. The harness does not read it in place. A program run as root copies its
  ordinary files and directories to a directory of the harness's that the agents cannot see,
  starting from the runs' directory, which the agents' account cannot rename. It opens
  nothing for reading because of what its name was a moment ago: each name is first opened
  as a path only, which reads and starts nothing and holds on to one file; the kind and the
  owner are asked of that handle; and only an ordinary file or a directory of the agents'
  account is then opened to be read, through the handle, so it is the file that was judged.
  A link, a pipe, a socket or a device is never opened. A file or directory that is not the
  account's the harness was told the agents run as stops the copy; so do limits on names
  (counted while a directory is listed, with no list held), bytes and depth. It has a time
  limit that the kernel enforces on it, an alarm it does not catch, so it cannot outlast it
  whatever it is doing; the harness waits for its end, takes an answer only from a copier
  that ended by itself and well, and removes whatever a failed copy left. The checks and the
  leak detector read the copy.
- **The sweep.** When a run is over, every process of the agents' account in the sandbox is
  ended, whatever session it put itself in.

What this does not change, and why no report made this way qualifies either: no proxy is
started by anything but a test, and the report holds no result of its job's boundary checks,
which it says itself (`no-boundary-check`: "How the gate is kept to it"). A `grader` check's
probe and the leak detector's `git` are run as the work's account when the harness was given
one ("Running the work to grade it"). When it was not, a task that has such a check is refused
on this side, and the commits are what `git` says on the agents' side (`commits-inside`).

The tests that make a sandbox need root and are skipped where the suite is not root, as the
sandbox's own are. What shows the arrangement on the hosted runner is a step of the job
"Memory benchmark agents", after that job's boundary check: the harness runs as the runner's
own account, which is not root, with `orrery-bench` inside, for the four tasks none of whose
checks runs the work, under the stand-in agent, Claude Code and Codex and both baseline arms.
The step fails unless the sandbox's eight checks held and all 24 runs completed. The
harness's log goes to a file and is not printed into the job's log. A step after it runs the
other eleven tasks, whose checks run the work, the same way under the stand-in agent and both
arms, with a third account, `orrery-work`, for the work. It fails unless all 22 runs completed
(a probe or a `git` that could not be run as that account is an error of its run) and the
report names `no-boundary-check`, and nothing else, against its leaks and its grades.

## What is left

- **Spend.** A misbehaving agent can use the run's budget, up to the ceiling.
- **The kernel.** An exploit that makes `orrery-bench` root on the runner would reach a proxy's
  memory and the evidence. The runner is a single-use virtual machine and the keys are limited
  as above.
- **What the tasks can be made to accept.** Collecting a grade outside does not make a check a
  good one. Work that satisfies a check without doing the task is a fault of the task.
- **Other systems.** Scheduled runs are on GitHub-hosted Linux runners only (one job per
  machine, discarded after). The job refuses to start anywhere else. Windows and macOS are not
  covered.

## The job's evidence

**Status: part of step 5, and built. It is the second half of the report's stamp
("How the gate is kept to it"). Built: the job's identity in every report (`job.js`; what a
command wrote and the receipts of the stopped wrapper's control name no job and are not
evidence), the record of a locked install, and `qualify.js` with every row of the table.
The proxies' counts and what they measured, in all and for each request, are compared, and
what each proxy says it was is read: from files that are made up, and in the job "Memory
benchmark stand-in" from a stand-in proxy's own last state, of which the counts, the spend
and the spend run by run have to hold and the row of the proxies' provider has not to. Only
the scheduled job starts a proxy that holds a key. The hosted job
"Memory benchmark agents" runs it on a stand-in run and requires that the report qualifies
for nothing and does not say that its proxies were the providers' own
(`qualify.js --of-another-job`). A job whose calls took a proxy can require of its
report as well that the proxies' counts and spend hold, the spend run by run too (`--counts-compared`), and the job "Memory benchmark stand-in" does. Also built: reading files out of a run's artifact as data (`artifact.js`) and
making the qualified report again from them (`qualify.js --again`, `madeAgain`), both tried on
archives that are made up. The hosted job runs `--again` as well, on an archive `zip` makes on
the runner of the job's own files, laid out as its artifact is, and requires the same report;
beside it, as a control, an archive with the harness's report in place of the qualified one
has to be refused. That archive is not the artifact GitHub serves, and no job reads one of
those. Built too, on listings and answers that are made up: the judging of what GitHub lists
of a run and its artifacts (`history.js`), and the program that asks GitHub for the runs and
their artifacts and gives the gate its history (`github.js`, `collect-history.js`). The job
"Memory benchmark gate" runs that program. The scheduled workflow is built, and has run where
a person started it and not yet by its schedule: the history holds no run. A report can
count for the gate, and the gate does not pass (the status at the top says why).**

The harness knows how it made a report: which account it ran as, how the work was run, where
the commits were read. It names those reasons itself. It does not know whether the sandbox it
ran beside was a boundary, or whether the work's account was given no more than it should be. Two
other programs of the job found that out (the boundary check and the grading acceptance
check), and a report that said "they held" would be giving its own word for another program's
finding. So the
harness names `no-boundary-check` in every report it writes, and goes on doing so. No option of
`run.js` takes the reason off.

**A program of its own takes it off, from files.** `qualify.js`, which the job runs after the
benchmark as the workflow's account, is given files and nothing else:

| File | Written by | What has to hold |
| --- | --- | --- |
| `job.json` | the job's first step, from the runner's own variables: workflow, run id, run attempt, commit, branch, event | the workflow is the scheduled one, the branch is `main`, the event is `schedule` or `workflow_dispatch` |
| `boundary.json` | `boundary-check.js` | the committed `boundary-holds.jq` exits 0 on it |
| `grading.json` | the grading acceptance check (step 4) | its committed verdict, a file of `jq` as the boundary check's is, exits 0 on it |
| `outside.json` | `run-outside.js`, about the benchmark's own command | it ran, beside a sandbox every check of which held |
| `install.json` | `install-agents.js`, installing from the committed lock of the agents' whole dependency graph | the digest it names is the digest of the lock at the job's commit |
| each proxy's last state (`proxy-<provider>.json`) | the proxy | four rows for all of them. `counts`: there is one for every provider a run has an agent of, each is the last state of a proxy of this job that never stopped forwarding, and its counts are the gateway's (below). `spend`: what each measured is what it says it spent, and the requests' costs are, in all, what the proxies measured (below). `split`: each request of each run cost what the proxies kept for the calls that named it, and nothing a proxy measured is left over (below). `provider`: each says, in a state of this job, that it was the provider's own proxy and not a stand-in (below) |
| `report.json` | `run.js` | it is a valid report, made under the gate file at the job's commit, and names `no-boundary-check` and no other reason under each figure |

Every program in that table is given `job.json` and copies it into what it writes, and
`qualify.js` requires each file to hold the same one, so that a file of another run is never
taken for this run's. The verdict on `boundary.json` and `grading.json` is made again here, by
the same files of `jq` the job's own steps use, from the rows: a `status` or an `ok` in a file
is not taken for it.

A verdict says which rows have to be there by name, and not by how many there are. Every
result a check writes has an `id` that does not change, beside the sentence that says the same
to a person, and each file of `jq` requires the ids it expects, each once and in the order the
check makes them (`boundary-holds.jq` and `control-caught.jq` through `boundary-ids.jq`,
`inside-ran.jq` and `outside-ran.jq` through `closed-ids.jq`, `grading-holds.jq` in itself).
A file with the right number of rows in which one is missing, is there twice or has another
name does not hold. The rows are a list: `jq` goes through the values of an object as it goes
through the entries of a list, so every verdict requires the list, and an object that holds
the same rows under keys does not hold. What no file of `jq` asked this way can see is a key
written twice in one object: `jq` keeps the last, as `JSON.parse` does. The ids of the boundary check are those of the job's own way of making it,
with one planted device: the check names that control once for each device it is given, so a
report made with two devices, or with none, is not one the verdict holds for. A result says
whether it held as `true` or `false` and nothing else: the control counts as caught only when
the one check it is there for says `false` and every other result says `true`, so a result
that says nothing, or says it another way, is not taken for either. A report of a command run
in or beside a sandbox that names an error does not hold, whatever the command's status: what
went wrong after the command ran is written beside what was found out by then. And a verdict
judges one report, which has to be all it is given (`alone.jq`): `jq` goes by the last value
it read, so a file that holds a report after another value does not hold either. The verdicts are tried on reports written out as data, by
a workflow of their own that installs `jq` (`memory-benchmark-verdicts.yml`).

What it writes is the qualified report: `report.json` with the reasons it found, and with the
job and the SHA-256 digest of each file above (`evidence`). Where the rows of
`boundary.json`, `outside.json`, `install.json` and `report.json` hold, and every file holds
the same job, `no-boundary-check` is not named. Where one of them does not, it stays. Six
reasons are new, and only `qualify.js` names them:

- `no-grading-check`, against the grades, where the row of `grading.json` does not hold;
- `no-count-comparison`, against the cost, where the row of the proxies' counts does not hold;
- `no-cost-comparison`, against the cost, where the row of the proxies' spend does not hold;
- `no-cost-by-run`, against the cost, where the row of what each run cost does not hold;
- `no-provider-proxy`, against the cost, where the row of the proxies' provider does not
  hold;
- `not-the-scheduled-job`, against all three, where the row of `job.json` does not.

**The proxies' counts.** A run checks its backend's counts against the proxy while both are
there, and its report keeps what the backend counted (`calls`). `qualify.js` makes the
comparison again over the whole job, from files. A proxy is judged where its file is there,
and so is the proxy of every provider a run has an agent of, whether its file is there or
not. The row holds where each of them wrote its last state in this job (`closed` is `true`,
and the job it names is `job.json`'s), never stopped forwarding, and left no call waiting and
nothing reserved; every run says what it handed to the proxy of each provider it has an agent
of; in each run, every call handed over got a whole answer; and the proxy counted, as forwarded
or as refused, exactly as many calls as the runs handed to it in all. A run's counts are asked
before they are added, so one run's call without an answer is not made up for by another's
answer without a call. So a proxy that counted a call no run of the report made does not hold,
and neither does one a run called that has no file, a run of the job that is left out of the
report, or a file that is a state from before the proxy was closed. Each word of a state is
asked as the literal the proxy writes. A report none of whose runs has an agent has no
comparison.

What that row is and is not: it compares how many calls there were, and not what they cost,
which is the next row's. The proxy's file is the word of the account the proxy ran as, as
every file here is the workflow's own word, and the row holds of a stand-in's proxy as it
does of a provider's. That is why it does not let a cost qualify by itself: the other rows
of the proxies have to hold as well.

**The proxies' spend.** A request's cost in the report is what the harness read from the
proxies' running totals as the request ended (`harness.js`). That the report was written
with those readings in it is the report's own word, so `qualify.js` holds the costs against
the same job's proxies, from files, as it does the counts. The same proxies are judged, and
each has to have left the same kind of state: its last, in this job, of a proxy that never
stopped forwarding and has no call waiting and nothing reserved. Then:

- What a proxy says it spent (`spentMicroUsd`) has to be what it measured: the sum of what
  its models' whole answers cost by their usage (`models`, each model's `costMicroUsd`).
  The two differ in one case. A proxy that cannot say what a call cost keeps the call's
  whole reservation as spend and stops ("The spend bound", above): that is a bound on what was
  spent and no measurement of it. Such a state says why it stopped, and its spend is more
  than its models' costs, and either is a row that does not hold. So a cost that qualifies
  has no reservation in it.
- Every request that was started, in a run that has an agent, says what it cost. One that
  does not was measured by nobody, and is not taken for a request that cost nothing. A
  request that was not run made no call. And a run that has no agent called no proxy, so a
  request in it that says a cost other than 0 says one that no proxy measured.
- The costs of all the requests are, in all, exactly what the proxies spent in all.
- Each proxy is held to its own provider's runs before the sum is: a run costs only at the
  proxies of its own agents' providers, so a proxy spent no less than the runs whose agents
  are all its provider's cost, and no more than the runs that have an agent of its provider
  cost. Where no run has agents of two providers, that is each proxy's spend exactly.

A millionth of a dollar more or less on either side, with the same job, the same proxies
and the same counts of calls, and the row does not hold: the cost names
`no-cost-comparison` and does not qualify.

What that row is and is not: it is an agreement of sums, and of nothing finer. It reads what
a proxy measured in all and for each model, and not what the proxy measured for which
request, so the row does not say that each request cost what the report says of it, or which arm's
requests cost what. And within a run that has agents of two providers it does not say which
proxy measured what. What it says is that the report's costs add up to what the job's
proxies measured by their end, to no more and no less, and that none of it is a reservation.
Like the counts it holds of a stand-in's proxy as it does of a provider's, since a stand-in
measures by the committed prices too, and it asks nothing of a provider's billing: what a
proxy measured is the usage in the provider's answers at the committed prices
(`prices.json`), and no invoice.

**What each run cost (`split`).** The gate compares the cost of one configuration and arm
with another's ([GATE.md](GATE.md)). An agreement of sums over the whole job does not show
that comparison to be the proxies': a baseline that cost $1.00 and a candidate that cost
$1.20 fail the allowance, the same two amounts taken for each other's pass it, and the job's
total is $2.20 either way. So a cost qualifies only where each request of each run is shown
to have cost what the proxies measured for that request's calls, which sums to each run and
to each configuration and arm. A proxy keeps that record: what the calls that named each mark
cost, by its own measure ("The proxies", above: `marks`), and a run's backend names the run
and the request with every call ("The harness and the gateway"). `qualify.js` holds the
report against it, from files. The same proxies are judged, and each has to have left the
same kind of state as for the counts. Then:

- Every request of the report makes a mark that no other request of it makes (`mark.js`: the
  run's task, configuration, arm and seed, and the request's id). Two that make one mark, as
  two runs of one key would, have no cost of their own in a proxy's record.
- What each request says it cost is exactly what the proxies kept under its mark, in all.
  Each request is held by itself: a millionth of a dollar that one says too many and another
  too few is found, though every sum is the same.
- Nothing a proxy measured is left over. None of it is under a mark that is no request of
  the report: the mark of a run alone, which a call made while no request was running
  carries, or of a run or a request the report does not have. None is at the proxy of a
  provider the request's run has no agent of. None is under no mark (`unmarked`). And what a
  proxy says it spent is the sum of what it kept under its marks, so a reservation that was
  kept as spend, which is under no mark, is in no request's cost.
- Every request that was started, in a run that has an agent, says what it cost, as for the
  spend.

Two runs' costs taken for each other's, with the same job, the same proxies, the same counts
of calls and every sum the same, and the row does not hold where every other row does: the
cost names `no-cost-by-run` and does not qualify. The tests hold that both ways, said by the
report and said by a proxy.

What that row is and is not: it holds a request's cost by the request's mark, and a mark
says no more than whoever wrote it knew. Which mark a call carries is the word of the
workflow's account, which runs the gateway and its backends: an agent chooses none, and a
proxy cannot tell which run a call was made in. The request in a mark is the one that was
running when the call arrived at the gateway, which is when it arrived and no proof of what
caused it. A call that an agent makes for one request's work and that first arrives when the
next request of its run is running is under the next one's mark, and in the next one's cost
by the harness's reading as well: the two records agree, and the cost is in its run, and so
in its configuration and arm, and in the wrong request of it. One that arrives when no
request is running is under the mark of the run alone, and where it cost anything the row
does not hold. One that arrives in a request and is priced only after that request's cost
was read, because its body or its answer came late, keeps its cost under that request's
mark, which was made when it arrived. The harness's reading has that cost in a later
request, or in none where no request is read after it. So the two records do not agree and
the row does not hold: with the cost in a later request the job's total is the same, the
agreement of sums holds, and the cost still does not qualify. A gateway and its backends are
one run's, so no call is marked with another run. Within a run that has agents of two providers the row does not say which proxy kept
what of a request's cost, since the report has no cost of one provider. Like the spend it
holds of a stand-in's proxy as it does of a provider's, and the job "Memory benchmark
stand-in" requires that it holds of its own, of real agents' calls. And it asks nothing of a
provider's billing: what a proxy kept is the usage in the provider's answers at the committed
prices (`prices.json`), and no invoice. The agreement of sums stays as a row of its own
beside it.

**The proxies' provider.** The same proxies are judged: each whose file is there, and the
proxy of every provider a run has an agent of. The row holds where each of them says, in a
state that names this job and its own provider, that it was not a stand-in: `standIn` is
`false`, asked as that literal. A proxy writes `false` there only where it was started for
its provider's own host with the provider's key (`startProviderProxy`), and `true` where it
was started for a stand-in with a canary; neither is an option a caller can set, and a proxy
is started one way or the other by whether it is given a stand-in's address. One stand-in
among a job's proxies, a state that does not say which it was or says it another way, a file
that is not there for a provider a run called, and the row holds of none. It does not ask
that the state is the proxy's last or that its counts or its spend agree, which are the
other rows'.

What that row is and is not: it is the proxy's word read, and is no finding of
`qualify.js`'s about where a call went. Nothing in a state file could be: the file is written
by the account that ran the proxy, and what that account did is the workflow's, at the commit
the job names. So the row is worth what three things are worth together. The scheduled
workflow starts each proxy with its provider's key and with no stand-in's address: its test
runs that step and holds the arguments each proxy is given to a list that has no such option,
and holds the workflow's text to naming neither the option nor the variable a stand-in takes
its canary from (`memory-benchmark-scheduled-job.test.js`). GitHub says which
workflow, at which commit, the run of an artifact was, which the history asks for every run
(`history.js`). And the report is made again from the artifact's files before the gate is
given it, so a report that says the row held beside files that do not give that is no
report. On every pull request the same program reads a stand-in proxy's own state in the job
"Memory benchmark stand-in" and has to find that the row does not hold
(`qualify.js --of-another-job`): a report of any job but the scheduled one that says its
proxies were the providers' own is refused.

A file that is not there is a row that does not hold, and so is one that holds another job:
what is missing or does not match counts for nothing. A report without `evidence` has to name
`no-boundary-check`, and a report that does not name it has to have `evidence`: the report's
schema says so (`report.js`).

The pull request job runs `qualify.js` too, on its stand-in run, so the whole path is made on
every pull request. That report keeps every reason that is true of it: it is not the
scheduled job's, and a run with the stand-in model has no proxy and so no comparison of
counts. The job requires that it qualifies for nothing and names `not-the-scheduled-job`. It
does not require that this is the only reason, which would ask the program to pass over what
the run lacks. That the event alone keeps a report from qualifying is shown by a test, on a
made-up set of files in which every other row that is built holds, the proxies' counts and
spend among them.

**The gate does not take the qualified report's word either.** Qualifying is a function of the
files: the same files give the same report, byte for byte. The gate is given a run's whole
artifact, makes the qualified report again from the files in it, and counts the run only when
what it made is the report it was given. A qualified report without its files counts for
nothing. What makes it again is the gate's own: `qualify.js`, the two files of `jq` and the
schema of each file are taken from the checkout the gate runs from, chosen before any
artifact is opened. An artifact is data. Nothing in one is run, and nothing in one says how
it is to be judged. There is one implementation of each verdict, the reviewed file of `jq`,
for the job's step, for `qualify.js` and for the gate.

The reading is built (`artifact.js`), and so is making the report again from what it reads
(`madeAgain`, and `qualify.js --again <artifact.zip>` for a person or a step). A run's
artifact holds the files of its evidence in `evidence/` and the qualified report beside them,
`qualified.json`. `madeAgain` qualifies those files with the gate file, the lock and the files
of `jq` of its own checkout, and gives the report only where what it made is, byte for byte,
the one the archive holds. Otherwise it gives one of four sentences of its own: the archive
cannot be read, it holds no `qualified.json`, its files give no qualified report, or its
report is not the one its files give. A verdict that could not be made (no `jq`) is none of
those: it is a fault of this side and no finding about the archive, and `--again` ends with 2
for it, with 1 for a finding and with 0 for a report. What a report made again shows is that
it is what its files give under this checkout. It does not show which run the archive is of,
and it does not make the report count: the gate asks neither of these yet.

Whose lock that is matters once the archive is another run's. `--again` uses the lock of its
own checkout, which is the run's own lock only where the archive is of the commit that is
checked out: a job asking it of its own files, which is all `--again` is for. `history.js`
judges the archives of other runs, and keeps two checkouts apart. The code and the
files of `jq` are those of the checkout it trusts, its own. The lock's digest it gives
`madeAgain` is the digest of the exact bytes of the lock at the commit GitHub says the run was
of, and not the digest of its own checkout's lock. A lock it could not get is no lock: the run
is not counted, and `madeAgain` throws where it is given no digest. Under another lock's
digest the row of `install.json` holds in no report that is made, so an archive whose report
says that row holds gives no report. The tests of `history.js` show all three on archives
that are made up: a run whose report is given where only the trusted checkout's lock differs
from the run's, and no report where the run's lock was not got or is another's.
This holds each run to its own lock. It does not hold the runs of a streak to one lock.

The archive and the files of a job's evidence are read as ordinary files, without following a
link, and up to a limit that is held while they are read (`ordinary-file.js`): at most one
byte past the limit is taken from a file, whatever size the file is said to have and however
it grows meanwhile. `job.js` reads the same way, wherever a program is given a job's file
(`--job`, 64 KiB at most) and wherever a report is asked whether it names the job (`--names`,
64 MiB at most): a file that is a link, or that holds more, is a file that cannot be read.

An artifact is a ZIP archive, and `filesOf` is given its bytes and the names it wants: it gives
the bytes of each, or nothing for one that is not there as an ordinary file of at most a
limit. No entry is written to a disk, no name in the archive is used as a path, and nothing
is inflated past the size the directory gives.

A ZIP archive says everything about a file two or three times: in its directory, in the
record in front of the file's data, and in a descriptor behind the data where the archive was
written as a stream. Readers differ in which they go by, so an archive in which they differ
is two archives. This reader takes an entry only where all of them say the same, in one of
two forms: as a stream, which is what `upload-artifact` makes (the record in front leaves the
checksum and the sizes at zero, and a descriptor with its signature gives them as the
directory does), or in place (the record in front gives them as the directory does). In both,
the name, the method, the flags and the version needed are the same in the two records, and
the data is the whole of the span they give: a deflated stream ends exactly where the span
does and inflates to exactly the size and the checksum given.

An entry is not there where it says it is anything but an ordinary file (by its mode where it
was made on Unix, and by its DOS attributes there and on the systems that keep them; made on
any other system, it is not there), has a password or a flag the reader does not know, a
method other than stored or deflated, a version needed above 2.0, or the 64-bit format. An
archive whose directory cannot be read to its end, that has an entry starting in another file
of a split archive, or that holds a name it was asked for twice, is refused whole.

**Which run an artifact is of is GitHub's word, not the artifact's.** The gate's history is
made from what the API lists: the completed runs of the scheduled workflow on `main`, and the
artifact each one uploaded. The judging of that is built (`history.js`), and is tried on
listings and archives that are made up. It is given what GitHub listed of a run and of its
artifacts, the bytes of the archive and the bytes of the lock at the run's commit, and asks
GitHub nothing itself.

The asking is another program's (`github.js`, and `collect-history.js` which prints the gate's
verdict over what was collected). It is built and tried on answers that are made up, with a
function in place of `fetch`. The job "Memory benchmark gate" runs it (below, "The job that
asks"). What it holds to:

- **It asks four things and no others:** the latest completed runs of the scheduled
  workflow's file on `main` whose event is `schedule` (one page, 100 at most), the artifacts
  listed under a run (a run with more than one page of them is not answered), an artifact's
  archive, and the lock's file at a run's commit.
- **The token goes to the API and nowhere else.** The API is asked at an `https` address and
  is not followed anywhere. It answers a request for an archive with another address: that
  one is fetched without the token or any header of this side's, has to be an `https` one, and
  is not followed further.
- **Every answer is read within a limit that is held during the read.** No more than the
  limit and one byte is kept, and a body that is more is not read to its end. A listing that
  is larger is not an answer. An archive that is larger is not got, and its run has no report.
  A lock that is larger, or that the repository does not have at the commit (a 404), is no
  lock, and its run has no report. Any other answer for the lock is not an answer, and is not
  taken for "no lock".
- **Everything is asked within a time, which covers the answer's headers and its body.** A
  limit in bytes is no limit in time. A listing or a lock has a minute, and an archive five,
  for both of its addresses together. Where the time is over, what was waited for is left,
  whether or not it heeds being told to stop, and that is GitHub not answering (`ETIMEDOUT`):
  the program ends with 2, and it is no finding about a run. An archive that is late is not
  one that is larger than is read.
- **No answer's body is left unread and open.** The body of an answer that was not what was
  asked for, that was larger than is read, or that was late, is cancelled, and nothing of it
  is read.
- **Every run GitHub lists is judged, and a listing that is not what was asked for is not
  judged at all.** Where a run in the listing is not one the schedule started on `main`
  (`scheduledRun`), or two share an id or a number, nothing is said of any run. The runs are
  put in the order of GitHub's count of the workflow's runs, oldest first.
- **Where it was stopped it says a stage and a code, each of a fixed list, and nothing of an
  error or of what GitHub answered.** Of a run it prints the run's id and one of this side's
  own sentences.
- **It ends with 0 where the gate passes, 1 where it does not, and 2 where nothing was found
  out** (GitHub did not answer, no verdict could be made, the file could not be written, or it
  was called wrongly). A 2 is no finding about any run. It does not write over a file.
- **The verdict it writes names the job that asked,** where it is given that job's file
  (`--job job.json`, with `--out`), as every file does that a program of a job writes of it.
  The file is read before anything else is. One that does not hold a job is one more way that
  nothing was found out, said as the stage `job`: the token is then not looked for and GitHub
  is asked nothing. The job named is the one that asked, and is none of the runs the history
  is of.

**The job that asks.** `.github/workflows/memory-benchmark-gate.yml` runs the program on a
GitHub-hosted runner and keeps the verdict it writes, held to what it says of itself by
`tools/test/memory-benchmark-gate-job.test.js`. It is started when a run of the scheduled
workflow has completed and by hand, and by no pull request.

- **The program that is handed the token is `main`'s.** A step's own environment does not
  hold back a program that is handed a token, so the program a pull request brings is never
  handed one: no event of a pull request starts the workflow, and its job runs in this
  repository and on `main` only. After a run of the scheduled workflow it runs only where
  that run was of this repository's `main`, because a workflow of that name can be run from
  a branch or a fork. Started by hand on another branch it is not run.
- **A pull request's program is tried with no token,** by another workflow
  (`.github/workflows/memory-benchmark-gate-checks.yml`), which a pull request starts and
  nothing else does. It is given a read of the contents and nothing else: no read of the
  runs or their artifacts, no token in any step, no secret and no environment. It runs the
  control below, the same text, and the tests of the history on answers that are made up
  (`github.js`, `history.js`, `collect-history.js` and the two workflows' own test). The
  test holds the two files apart: no event starts both, and which of them may read what.
- **The job that asks names no secret and has no environment.** It is given a read of the
  repository's contents and of its runs and artifacts, and nothing else. The token is in one
  step's environment, which hands it to the program. Nothing is installed: the program needs
  Node and `jq`.
- **A control first, with no token.** Asked with a file that holds no job, the program has to
  end with 2, print no history, write no verdict and say that it stopped at the job. A job
  that passes has seen the program find nothing out on that runner.
- **It requires that something was found out, and nothing of the gate.** The step ends well
  where the program ends with 0 (the gate passes) or with 1 (it does not), and says which. A
  2, or any other end, ends the job. So the job going well says nothing of the gate: the
  verdict is in its summary and in `verdict.json`.
- **The verdict names the job,** and is asked whether it does (`job.js --names`). It is kept
  with the lines the program printed and the job's file, as the artifact
  `memory-benchmark-gate`, for a person. No job reads it.

What a verdict of this job is worth is what the program's is: it is GitHub's word for which
run made an artifact, and it is not independent of the scheduled workflow's own account. And
the gate does not pass today whatever the history holds, because the spread from run to run
is not recorded (#1389) and Orrery's own arms are not built (#1400) ([GATE.md](GATE.md)).

A run is in the history only where GitHub lists it as a completed run of the scheduled
workflow's file, in this repository and from it, on `main`, whose event is `schedule`. A run a
person started (`workflow_dispatch`) is not in the history: it adds nothing to a count of runs
in a row and ends none, though `qualify.js` lets its report qualify. A run of the schedule has
a report there only where all of this holds, and is otherwise a run with no report, which did
not pass and ends a count of runs in a row:

- GitHub lists the run as ended in success: its status is `completed` and its conclusion is
  `success`, each as that literal (a run that failed, was cancelled or timed out, or whose
  conclusion is not said, has no report, whatever it uploaded);
- it is the run's first attempt (a run that was started again has no report: a run is not
  made to pass by running it until it does);
- GitHub lists exactly one artifact of the name under the run, with the run's id and commit,
  made after the run began, not expired, of at most the size that is read, and with a SHA-256
  digest of its archive;
- the archive that was fetched has that digest;
- the archive gives its qualified report again (`madeAgain`), with the code and the files of
  `jq` of the checkout that judges and the digest of the lock at the run's commit, as above;
- `job.json` in the artifact names the run the API listed: the same repository, workflow, run
  id, attempt, commit, branch and event.

Why a run has no report is one of `history.js`'s own sentences or one of `qualify.js`'s.
Nothing a listing or an archive said is repeated in it, and the gate says only that the run
has no report.

**What this rests on, and its limit.** The boundary it serves is the one this page draws: the
agents' account and the work's account are not trusted, and neither can read or write the
files in the table or what the job uploads. Against them, making the report again from the
files, with GitHub's word for which run made the artifact, is enough. It rests on the workflow
file and the programs at the job's commit, which are reviewed code on `main`, and on GitHub
for the run.

It is not independent of the workflow's own account. That account wrote every file in the
table and uploaded them, so if it is compromised, or the harness is at fault, every file can
say what it likes and all of this agrees with it. A signature or an attestation made by that
same account would not close the gap: it would vouch for what the account gave it. Closing it
takes a producer of evidence that the job's account cannot write, protected separately. This
design does not have one, and no report it qualifies is evidence against a compromised
workflow account.

**What a scheduled run needs before any figure of it qualifies**, beside the keys: the work's
account and the grading acceptance check in the job (step 4), the agents installed from the
lock, and this.

## Considered and not chosen

- **The key in the gateway, as the code is shaped today.** One account, so any agent can read
  it. This is what review of #1388 ruled out.
- **Rejecting packets by account, with the runner's loopback left open.** It keeps a key from
  leaving, but leaves every service on the runner's loopback and every socket file reachable,
  and none of those was reviewed. A network namespace has no such list to audit.
- **A count of calls in flight as the spend bound.** It bounds calls, not dollars.
- **The harness inside, with its results labelled diagnostic for good.** Then nothing could
  ever count toward the gate.
- **A grader inside the sandbox that runs the work as its child** (an earlier revision of this
  page). The child has the grader's account, environment and open files, and the verdict would
  be written from inside.
- **A container per agent.** The same kernel boundary with more parts, and the Docker socket is
  root. It would add a boundary between agents, which neither the keys nor the evidence need.
- **Giving each agent its own key and trusting the agent.** The agents run arbitrary code.

## Build order

Each step is its own pull request, and none before the fifth has a secret.

1. The sandbox, the launcher and the boundary checks as a job on the hosted runner, with the
   canary. This is where claim 2 and claim 3 are shown on the real runner.
2. The proxy with reservations and socket files, the price file with limits, the gateway's
   hosted backends. Cost qualifies from here.
3. The harness and the gateway outside the sandbox; the report's stamp; the gate counting only
   reports that qualify. Leaks qualify from here, but for the commits, which wait for step 4
   (built: `git` as `orrery-work` on the copy).
   Checks on files are collected outside from here, but a report's grades qualify only when
   all of its checks do.
4. Graders outside the sandbox that have the launcher run the work as `orrery-work`; probes; the
   grading acceptance check on the hosted runner. Grades qualify from here, and not before.
5. The scheduled workflow and the keys. It needs steps 1 and 2. Its reports stay diagnostic,
   by their stamp, until steps 3 and 4 are in.

## One-time setup, when this is built

Environment `memory-benchmark`: deployment branches `main` only, no required reviewers. It has
to be there, with that rule, before the workflow is on `main`: GitHub makes an environment
that a job names and that is not there, and makes it with no rule. Its variable
`ORRERY_MEMORY_BENCH_CEILING_MICRO_USD` is the spend ceiling, in millionths of a dollar, for
the whole job: it is shared in equal parts between the proxies the job starts, so what they
spend and hold in reservations together never passes it (a smoke run starts one proxy, with the
lower of this and $15, and a baseline comparison one, with the lower of this and $21). Without it no proxy is started.
Secrets `ORRERY_MEMORY_BENCH_ANTHROPIC_API_KEY` and `ORRERY_MEMORY_BENCH_OPENAI_API_KEY`, each a key
made for this benchmark alone: for Anthropic, in a workspace of its own with a spend limit set.
That workspace has to allow global inference: the proxy asks for it in every call, and "If a
request specifies an `inference_geo` not in this list, the API returns a 400 error"
(platform.claude.com/docs/en/build-with-claude/data-residency, read 2026-12-01).
With one set, that provider's configuration runs and the others are NOT RUN by name; with none,
the whole run is NOT RUN, which is not a pass.

**Which configurations a job runs is a program's to say (`plan.js`), and it is built. The
stand-in job asks it on the hosted runner, with no key, and the scheduled job asks it the same
way.** It is
told which providers a proxy was started for, and reads the definitions, the
price file and the gate file of its checkout. It reads no key and no environment variable. A
configuration the gate names runs where each of its agents has a proxy and the price file has
the model the agent asks for. Every other one is NOT RUN, by name and with the reason, in the
plan it writes (`--providers <list> --job job.json --out plan.json`). Before any proxy is
started, a job asks which providers a key could be used for at all (`--every-provider`), and
starts none for another: today that is both, and a provider whose key is not set still gets no
proxy. A later step is handed a list of the plan by the program (`--of plan.json --job job.json
--say run`), and not by a line of `jq`: the plan is made again from the checkout, the file has
to be that plan, whole, and of this job, and otherwise no list is said. The plan is a record
of what a job meant to run. It is no evidence of what ran, and nothing qualifies by it.

## Review

Answers from review of this page (2026-12-01), now part of it:

1. One shared unprivileged account is enough to keep the keys from the benchmark. It is not
   enough to make grades or leak evidence trustworthy: see "What evidence qualifies".
2. Network isolation is required. Clearing credentials from the environment is not enough.
3. One proxy and one credential per provider.
4. A child process is not a boundary for grading. Work that is run to be graded runs under an
   account stricter than the agents', inherits nothing of the grader's, and a grade from
   running it is diagnostic until the acceptance check has passed on the hosted runner.
