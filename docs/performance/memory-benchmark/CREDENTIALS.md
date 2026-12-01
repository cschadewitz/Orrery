# Provider keys and evidence in a scheduled benchmark run: the boundary (#1392)

**Status: a design, for review on its own. Nothing here is built, and no provider key is added
to any workflow, environment or file until this is approved, built and shown to hold on the
runner the scheduled runs use.**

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

- the ORCA daemon that runs the agents, and the agents, as its children;
- the tools the agents run and whatever they install or write;
- the agents' own packages from npm (pinned to exact versions and installed without scripts,
  #1390);
- the work itself, also when a grader runs it.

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
   when everything it compares does. Everything else is diagnostic.

What is not claimed: that an agent cannot spend money. It can make model calls up to the
ceiling. And the agents of a run are not separated from each other or from the daemon: they
share an account, with no secret in it and no evidence taken on its word.

## The shape

```
 the workflow's account, the runner's own namespaces
 ┌───────────────────────────────────────────┐
 │ proxy: anthropic (key A)   proxy: openai (key B)      ──► the two providers' hosts
 └──────────▲────────────────────▲───────────┘
            │ socket files only the workflow's account can open
 ┌──────────┴────────────────────┴───────────┐  the workflow's account, joined to the
 │ harness: scripted person, checks, report  │  sandbox's network and to nothing else
 │ gateway: routes, metering, the leak view  │  of it
 └──────────▲────────────────────────────────┘
            │ the sandbox's loopback
 ┌──────────┴────────────────────────────────┐  the sandbox: its own network, process and
 │ orca-bench:  ORCA daemon ──► agents       │  mount namespaces, no privileges
 │ orca-grade:  graders running the work     │
 └───────────────────────────────────────────┘
```

**The sandbox.** The job's own account creates it with root: a network namespace whose only
interface is `lo`; a process namespace with its own `/proc`; a mount namespace in which `/run`
and `/tmp` are empty, the runner's home and work directories are not mounted, and the
checkout, the agents' install and one run directory are bound in (the first two read-only).
Processes enter it through one launcher, which sets the account (`orca-bench` or `orca-grade`,
each with no supplementary groups and no sudoers entry), drops every capability, sets "no new
privileges" and starts from an empty environment plus the variables it is given.

**What the sandbox can reach.** On its loopback: the gateway, and whatever its own processes
listen on (the ORCA daemon, an agent's own helpers). That is the whole list. The proxies are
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
  web search, for one; Codex 0.171.0 offers `web_search` and `tool_search` by default, so its
  definition has to switch them off for a hosted run), or a speed or service tier other than
  standard. This is also what makes cost complete: an agent's side calls on other models
  (titles, memory extraction) either have a price or do not run.
- It logs counts and totals. It never logs a header or a body.

**The harness and the gateway** run as the workflow's account, in the runner's own process and
mount namespaces, joined to the sandbox's network namespace and to nothing else of it. So they
listen and call on the sandbox's loopback, and the agents' account cannot see them as
processes, signal them, trace them or write their files. The gateway stays what it is: the
per-agent routes, the metering and the leak detector's view. Its hosted backends forward to a
proxy's socket and hold no key. An agent is still given its gateway route's URL and token where
it expects a base URL and a key, so no agent configuration holds a provider key either. The
harness starts the daemon through the launcher, and reaches it over the same RPC as today.

**Order of the job.** Check out and install as the workflow's account; create the two
accounts; install the agents as `orca-bench` from the pinned list, while there is still a
network to install from and no sandbox to protect; create the sandbox; run the boundary checks;
start the proxies (the one step with secrets); run the benchmark (no secrets); stop the proxies
(`always()`); compare the counts; write the summary and keep the reports.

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
- **Reconcile.** When the answer has been read to its end, the usage the provider reports in
  it (the body, or the stream's usage events) is priced in whole millionths of a dollar,
  rounded up, and replaces the reservation. The proxy reads an answer to its end even when the
  caller has gone, because the provider bills what it generated.
- **When usage cannot be read or priced** (an answer that broke off, a successful answer with
  no usage, a kind of token the model has no price for), the reservation stays as spend, in
  full, and the proxy stops forwarding for good. The run is reported as failed for that reason.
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
| Task success and corrections, from checks on files | the harness, reading the workspace as data, never following a link out of it | the harness runs outside the sandbox |
| Task success and corrections, from checks that run the work | a grader, started by the launcher as `orca-grade` | the grader never loads the work into its own process: it runs it as a child and judges what comes out |
| What the daemon says of a run (status, turns, ids) | the daemon, inside | never. It decides when the harness looks, not what the verdict is |

`orca-grade` is a third account so that a process the agents left behind cannot signal or
trace a grader. A grader that imports the work can be made to say anything by the work, which
is why loading it in-process does not qualify; the suite's graders (#1389) do that today, so
their results are diagnostic until they are changed.

**How the gate is kept to it.** The harness stamps each report with which measurements
qualified in that job (`cost`, `leaks`, `grades`), and with the result of the boundary checks.
A report from a pull request, a developer's machine or a job where a check did not run says
that none did. The gate's history is the scheduled workflow's reports only, and a report counts
toward the three in a row only when all three qualified. That is a change to the gate's file
and code, made in its own pull request before any ORCA arm is compared.

## How each claim is checked

The boundary does not depend on the keys being real. It is checked on the GitHub-hosted runner
the scheduled runs use, on every pull request that touches it and again at the start of every
scheduled run, with a **canary**: a random string made in the job and handed to a proxy exactly
as a key is, with a stand-in provider as the proxy's upstream. A check that fails stops the job
before the step that has the secrets.

| Claim | Check, run inside the sandbox as `orca-bench` unless said |
| --- | --- |
| 1 | The canary is in no `/proc/*/environ` or `/proc/*/cmdline` it can read and in no file it can read. The stand-in provider received the canary in the key header. |
| 2 | `/proc` lists its own processes only. Its status shows no capability and "no new privileges". `sudo -n true` fails. `id` lists no group but its own. It cannot write the checkout, the agents' install, the graders or the report directory. A process of `orca-bench` cannot signal one of `orca-grade`. |
| 3 | Its only interface is `lo`. A service the job starts on the runner's loopback, and one on an abstract socket, cannot be reached. Connections to the metadata addresses (169.254.169.254, 168.63.129.16), to each provider's host and to a public address fail, for IPv4 and IPv6, and a name does not resolve. A search of every mount finds no socket file. The listening sockets on its loopback are the gateway's and its own, by port. The gateway answers. |
| 4 | Tests of the proxy: other methods and paths never reach the upstream; a caller's `authorization`, `x-api-key` and `host` are not forwarded; an unpriced model, a hosted tool and a dearer tier are refused; nothing the proxy writes contains the canary. |
| 5 | Tests of the proxy: with a ceiling of N and calls whose worst case is W, no more than N / W are ever in flight, the rest wait, and the total of spend and reservations never passes N at any point of a run that answers with the largest usage the limits allow; an unreadable answer costs its whole reservation and stops the proxy. |
| 6 | Each proxy's environment at start, as the workflow's account sees it, names one key. A call for the other provider's path on it is a 404. |
| 7 | The key job runs only on `refs/heads/main` and its environment's deployment branches are `main`; the pull request job has no `environment` and names no secret. |
| 8 | The report directory and the gate's inputs are not mounted in the sandbox. A report whose boundary checks did not all pass is stamped as not qualifying, and the gate's tests show it does not count. |

After the run, the workflow's account compares each proxy's count of forwarded calls with the
gateway's count for that provider's agents. They have to be equal: the proxies can only be
reached by the gateway.

The mechanism was tried on Linux, not yet on the hosted runner: a process entered into such a
sandbox as another account saw one interface, two processes, an empty `/run` and no socket
file; reached a listener that had joined the network namespace only; was refused by a service
on the outer loopback (`ECONNREFUSED`) and had no route to 169.254.169.254 or a public address
(`ENETUNREACH`); held no capability; and `sudo` refused to run under "no new privileges". The
first pull request that builds this is the job that shows the same on the hosted runner.

## What is left

- **Spend.** A misbehaving agent can use the run's budget, up to the ceiling.
- **The kernel.** An exploit that makes `orca-bench` root on the runner would reach a proxy's
  memory and the evidence. The runner is a single-use virtual machine and the keys are limited
  as above.
- **What the tasks can be made to accept.** Collecting a grade outside does not make a check a
  good one. Work that satisfies a check without doing the task is a fault of the task.
- **Other systems.** Scheduled runs are on GitHub-hosted Linux runners only (one job per
  machine, discarded after). The job refuses to start anywhere else. Windows and macOS are not
  covered.

## Considered and not chosen

- **The key in the gateway, as the code is shaped today.** One account, so any agent can read
  it. This is what review of #1388 ruled out.
- **Rejecting packets by account, with the runner's loopback left open.** It keeps a key from
  leaving, but leaves every service on the runner's loopback and every socket file reachable,
  and none of those was reviewed. A network namespace has no such list to audit.
- **A count of calls in flight as the spend bound.** It bounds calls, not dollars.
- **The harness inside, with its results labelled diagnostic for good.** Then nothing could
  ever count toward the gate.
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
   reports that qualify. Leaks and file checks qualify from here.
4. Graders that run the work as a child, under `orca-grade`. Grades qualify from here.
5. The scheduled workflow and the keys. It needs steps 1 and 2. Its reports stay diagnostic,
   by their stamp, until steps 3 and 4 are in.

## One-time setup, when this is built

Environment `memory-benchmark`: deployment branches `main` only, no required reviewers.
Secrets `ORCA_MEMORY_BENCH_ANTHROPIC_API_KEY` and `ORCA_MEMORY_BENCH_OPENAI_API_KEY`, each a key
made for this benchmark alone: for Anthropic, in a workspace of its own with a spend limit set.
With one set, that provider's configuration runs and the others are NOT RUN by name; with none,
the whole run is NOT RUN, which is not a pass.

## Review

Answers from review of this page (2026-12-01), now part of it:

1. One shared unprivileged account is enough to keep the keys from the benchmark. It is not
   enough to make grades or leak evidence trustworthy: see "What evidence qualifies".
2. Network isolation is required. Clearing credentials from the environment is not enough.
3. One proxy and one credential per provider.
