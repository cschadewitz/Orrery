# Provider keys in a scheduled benchmark run: the boundary (#1392)

**Status: a design, for review on its own. Nothing here is built, and no provider key is added
to any workflow, environment or file until this is approved, built and shown to hold.**

The scheduled benchmark (#1392) runs Claude Code and Codex against hosted models, so two
provider keys have to exist somewhere in a run. Today nothing in a run holds one, and the
model gateway says why it must stay that way as it is: its per-agent tokens are not a boundary,
because the agents, the daemon and the harness are processes of one account
(`tools/benchmarks/memory/gateway.js`). This page says where the keys live instead, what is
claimed about them, and how each claim is checked.

## What is run, and what is not trusted

A run starts real coding agents with every permission prompt answered "allow" and Codex's own
sandbox off, because the benchmark measures memory and not confinement. They write and run
code. The graders then run that code (`command` checks). So everything on the benchmark's side
of a run is treated as able to do anything its account can do:

- the agents, the tools they run and whatever they install or write;
- the agents' own packages from npm (pinned to exact versions and installed without scripts,
  #1390);
- the graders, which execute the agents' work;
- the daemon and the harness, which share an account with all of the above.

Trusted: the code on `main` (reviewed), the runner image, GitHub Actions and the providers. A
hostile change merged to `main` could send a key anywhere and is not what this design is about.

## The claims

1. **One holder.** A provider's key exists in one process of a run, that provider's proxy, and
   in the environment of the one workflow step that starts it. It is in no file, no command
   line, no log, and in no process of the benchmark's account.
2. **Another account.** Every process named under "not trusted" runs as an account that
   cannot read the proxy's memory or environment, cannot become the proxy's account or root,
   and cannot reach Docker.
3. **One way out.** Processes of the benchmark's account cannot open a connection to anything
   but loopback. A model call can only leave through a proxy.
4. **A narrow door.** A proxy forwards a fixed list of method and path pairs to one fixed host,
   only for models that have a pinned price, and stops forwarding when the run's spend ceiling
   is reached. A caller chooses none of: the host, the key, the headers the key travels in.
5. **One key per provider, used for that provider.** The Anthropic proxy is started without
   the OpenAI key and the other way round.
6. **`main` only.** Keys are secrets of an environment whose deployment branches are `main`,
   as in `plain-rule-judge-eval.yml`. No pull request run receives one.

What is not claimed: that an agent cannot spend money. It can make model calls up to the
ceiling, through the gateway as intended or straight at the proxy. And nothing here separates
the agents from each other or from the harness: they share an account, with no secret in it.

## The shape

```
 account: runner (the workflow's own)          account: orca-bench (no sudo, no docker, no egress)
 ┌──────────────────────────────┐              ┌───────────────────────────────────────────────┐
 │ proxy: anthropic  (key A)    │◄── loopback ─┤ gateway ◄── agents (Claude Code, Codex)       │
 │ proxy: openai     (key B)    │◄── loopback ─┤    ▲            ▲                             │
 └──────────┬───────────────────┘              │ harness ──► daemon ──► agents; graders        │
            ▼                                  └───────────────────────────────────────────────┘
   api.anthropic.com / api.openai.com
```

**The benchmark's account.** The job creates `orca-bench` with `useradd`: a home of its own, no
password, no supplementary groups, no sudoers entry. The harness is started as
`sudo -u orca-bench env -i PATH=… HOME=… node tools/benchmarks/memory/run.js …`, so it starts
from an empty environment, and the gateway, the daemon, the agents and the graders are its
children. The repository checkout is readable to it and not writable; its run directory and the
agents' install directory are its own.

**The proxies.** `tools/benchmarks/memory/provider-proxy.js`, with no dependencies, started
once per provider by the workflow's account, in the only step whose `env:` names a secret:

- It reads its key from one environment variable at start and removes it from `process.env`.
  The key is never an argument: `/proc/<pid>/cmdline` is readable by every account.
- It listens on `127.0.0.1` on a port it picks, and writes only that port to a file.
- It forwards `POST /v1/messages` and `POST /v1/messages/count_tokens` to
  `https://api.anthropic.com`, or `POST /v1/responses` to `https://api.openai.com`. The host and
  the paths are constants in the file. Any other method or path is answered 404 and never
  reaches the provider. Redirects are not followed.
- Of the caller's headers it forwards a named list (content type, the provider's version and
  beta headers), drops `authorization` and `x-api-key`, and adds the key itself. Of the
  provider's answer it returns the status, the body and a named list of headers.
- It reads the model id from the request. A model with no entry in the committed price file is
  refused before anything is sent. This is also what makes cost complete: an agent's side
  calls on other models (titles, memory extraction) either have a price or do not run.
- It refuses a request that offers the model a tool the provider bills outside token usage (a
  hosted web search, for one). Only the tool types the agent runs itself pass. Codex 0.171.0
  offers `web_search` and `tool_search` by default, so its definition has to switch them off
  for a hosted run, or every one of its calls is refused.
- It reads the usage the provider reports in each answer (the body, or the stream's usage
  events), prices it, and adds it to the run's total in whole millionths of a dollar, each
  call rounded up. It reads an answer to its end even when the caller has gone, because the
  provider bills what it generated. Once the total has reached the ceiling every further call
  is refused with a reason the harness reports as the run's failure. At most a fixed number of
  calls are in flight per proxy and the rest wait, so the overshoot is bounded by that number
  of calls and is reported.
- It stops forwarding for good when it can no longer say what the run cost: a successful
  answer with no usage, usage it has no price for (a cache write with no cache price, a speed
  or service tier other than standard, a hosted tool's count), or an answer that broke off.
- It logs counts and totals. It never logs a header or a body.
- It has no token of its own. A token would have to be held by the gateway, in the account it
  is meant to keep out, so it would add nothing. Instead the proxy counts, and its count is
  compared with the gateway's (below).

**The gateway** stays what it is: the per-agent routes, the metering and the leak detector's
view. Its hosted backends forward to a proxy's loopback address and hold no key. An agent is
still given its gateway route's URL and token where it expects a base URL and a key, so no
agent configuration holds a provider key either.

**No way out.** Before the proxies start, the job installs `iptables` and `ip6tables` rules
that reject every packet from `orca-bench` that does not go to loopback. The agents are
installed before that, as `orca-bench`, from the pinned list.

**Order of the job.** Create the account; check out and install as the workflow's account;
install the agents as `orca-bench`; close the way out; run the boundary checks; start the
proxies (the one step with secrets); run the benchmark as `orca-bench` (no secrets); stop the
proxies (`always()`); compare the counts; write the summary and keep the reports.

## How each claim is checked

The boundary does not depend on the keys being real, so it is checked on every pull request
that touches it and again at the start of every scheduled run, with a **canary**: a random
string made in the job and handed to a proxy exactly as a key is, with a stand-in provider on
loopback as the proxy's upstream. A check that fails stops the job before any real key is
used.

| Claim | Check, run as `orca-bench` unless said |
| --- | --- |
| 1 | The canary is in no `/proc/*/environ` or `/proc/*/cmdline` it can read, and in no file it can read under the runner's temp and work directories, `/tmp`, `/run` or its own home. The stand-in provider received the canary in the key header. |
| 2 | `sudo -n true` fails. `id` lists no group but its own. Reading the proxy's `/proc/<pid>/environ` and `/proc/<pid>/mem` is refused. `docker ps` is refused. |
| 3 | A connection to each provider's host and to a public address is refused, for IPv4 and IPv6. A connection to the gateway on loopback works. |
| 4 | Unit tests of the proxy: other methods and paths never reach the upstream; a caller's `authorization`, `x-api-key` and `host` are not forwarded; a model without a price is refused; the ceiling stops calls and the in-flight limit holds; nothing the proxy writes contains the canary. |
| 5 | Each proxy's environment at start, as the workflow's account sees it, names one key. A call for the other provider's path on it is a 404. |
| 6 | The key job runs only on `refs/heads/main` and its environment's deployment branches are `main`; the pull request job has no `environment` and names no secret. |

After the run, the workflow's account compares each proxy's count of forwarded calls with the
gateway's count for that provider's agents. More calls at the proxy than at the gateway means
something called the proxy directly; the run is then reported as failed for that reason, and
its cost is the proxy's figure.

## What is left

- **Spend.** A misbehaving agent can use the run's budget. The ceiling bounds it per run. The
  keys should also be made for this benchmark only, with a spending limit set at the provider,
  so the provider enforces a second bound that nothing in the repository can raise.
- **The kernel.** An exploit that makes `orca-bench` root on the runner would reach a proxy's
  memory. The runner is a single-use virtual machine and the key is the limited one above.
- **Results.** The harness shares an account with the agents, so this design says nothing new
  about an agent that tampers with its own grading. Cost is the exception: the proxies count it
  outside that account.
- **Other systems.** Scheduled runs are on GitHub-hosted Linux runners only (one job per
  machine, discarded after). The job refuses to start anywhere else. Windows and macOS are not
  covered.

## Considered and not chosen

- **The key in the gateway, as the code is shaped today.** One account, so any agent can read
  it. This is what review of #1388 ruled out.
- **A container per agent.** The same kernel boundary as a second account with more parts, and
  the Docker socket is root. It would add a boundary between agents, which the keys do not
  need. It can be added later without moving the keys.
- **Giving each agent its own key and trusting the agent.** The agents run arbitrary code.

## One-time setup, when this is built

Environment `memory-benchmark`: deployment branches `main` only, no required reviewers.
Secrets `ORCA_MEMORY_BENCH_ANTHROPIC_API_KEY` and `ORCA_MEMORY_BENCH_OPENAI_API_KEY`, each a key
made for this benchmark with a spending limit at the provider. With one set, that provider's
configuration runs and the others are NOT RUN by name; with none, the whole run is NOT RUN,
which is not a pass.

## Questions for review

1. Is one unprivileged account for the whole benchmark side enough for the keys, with
   separation between the agents left as later work? (Proposed: yes.)
2. Is closing the way out required, or is the absence of a key on that side enough?
   (Proposed: required. It is what makes the proxies' counts complete.)
3. One proxy process per provider, or one process holding both keys? (Proposed: one each.)
