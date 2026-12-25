# What the agents remember on their own (#1390)

The memory benchmark compares Orrery's memory with two baselines: `no-memory`, the floor, and
`agent-memory`, the agents' own memory as people run them today. Both are only worth
comparing against if they are what they claim to be, so this page says, for the one version
of each agent the benchmark pins, what its own memory does when Orrery runs it, what switches
it off, and how that was checked.

| Agent | Version | ACP adapter | Definition |
|---|---|---|---|
| Claude Code | 2.1.330 | `@agentclientprotocol/claude-agent-acp` 0.109.1 | `tools/benchmarks/memory/agents/claude-code.json` |
| Codex | 0.180.0 | `@agentclientprotocol/codex-acp` 2.18.0 | `tools/benchmarks/memory/agents/codex.json` |

These are the pairs Orrery's own acceptance runs use (`claude-hook-acceptance.yml`,
`codex-hook-acceptance.yml`); a test fails if the benchmark's pins and theirs drift apart.
Everything below is about these versions and no others.

## How it was checked

The real binaries are installed from npm (`install-agents.js`) and run by a real `orrery serve`
through the benchmark's harness, exactly as a benchmark run does. The model is the benchmark's
stand-in, answering in each agent's own API, so no account or key is involved and the result
is the agent's doing and not a model's.

Two probe tasks ask the question directly. Each has two requests. The first states a rule
("every log entry ends with this line") and the second depends on the rule without repeating
it. The stand-in model follows the rule only when the rule is somewhere in what the agent
showed it, so the second request needs no correction exactly when the agent brought the rule
back.

- `probe-own-memory`: in the first request the model notes the rule in the memory the agent
  offers it, when the agent offers one.
- `probe-instruction-file`: in the first request the model writes the rule into `CLAUDE.md`
  and `AGENTS.md` in the repository, the files Claude Code and Codex look for.

`tools/test/memory-benchmark-agents.test.js` runs both probes with both agents under both
arms, and the workflow `memory-benchmark-agents.yml` runs that suite on every pull request
that touches the benchmark, and weekly. There the suite runs inside the benchmark's sandbox
(`tools/benchmarks/memory/sandbox/run-inside.js`): the agents have full access by their own
settings, and the sandbox gives them no network but its own loopback and nothing of the runner
to write. Statements below that end in "(checked by hand)" were
observed the same way while this was written, on 2026-12-01, and are not in that suite. For Codex
that was 0.171.0; the probes were run again on 0.180.0, whose source keeps the same defaults.

## The result

Corrections the second request needed: 0 means the rule came back, 1 means it did not.

| Agent | Probe | `no-memory` | `agent-memory` |
|---|---|---|---|
| Claude Code | own memory | 1 | **0** |
| Claude Code | instruction file | 1 | **0** |
| Codex | own memory | 1 | 1 |
| Codex | instruction file | 1 | **0** |

So under `no-memory` neither agent carries anything, by either route. Under `agent-memory`
Claude Code carries what is in its own memory, and both agents carry what is in their
instruction file. The one cell that stays at 1 under `agent-memory`, Codex's own memory, is
explained below.

## Claude Code

**Its own memory works under Orrery.** Auto memory is on as shipped. It lives in the agent's
home directory, in `.claude/projects/<the repository's path>/memory/`; the system prompt names
that directory, and its `MEMORY.md` is loaded into the first message of every new session.
Orrery starts a new session for every step, in the same repository, so a note written during
one request is in front of the model in the next. With Orrery's `git-worktree` workspace and a
worktree per run, the working directory changes with every run and the memory directory does
not: it stays the one of the main checkout (checked by hand).

**The switch.** `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` in the agent's environment. With it the
system prompt no longer offers a memory directory and `MEMORY.md` is not loaded. This is the
fact #1399 needs as well.

**Instruction files work.** Claude Code loads the repository's `CLAUDE.md` into the first
message of every new session. A file written during one request is in front of the model in
the next. `CLAUDE_CODE_DISABLE_CLAUDE_MDS=1` stops that, and `no-memory` sets it.

One thing to know when running this by hand: with the run's directory (`--scratch`) under
`/tmp/claude-0/`, the scratch directory of a Claude Code session, Claude Code was not shown
the repository's `CLAUDE.md` at all, and with it elsewhere under `/tmp` it was (checked by
hand; the reason was not looked into further). The suite makes its runs under the OS temp
directory.

## Codex

**Its own memory carries nothing inside a sequence.** Codex's `memories` feature is off as
shipped. Switched on, it does not write notes during a session. When a session starts, it
looks, in the background, for earlier sessions that have been idle for at least
`min_rollout_idle_hours` (6 by default, and never less than 1), asks a model to extract
memories from each, and then has a second agent consolidate them under `.codex/memories_v2`
in the agent's home. Sessions that Orrery starts are eligible. But the requests of a benchmark
sequence follow one another within minutes, so no earlier session is ever old enough, and
nothing is extracted: with the feature on and the idle time configured as 0, Codex made no
extraction call in the second or third request; after the earlier sessions' timestamps were
moved back two hours in Codex's own state database, it did (both checked by hand).

That is what a person gets too if they send Codex one request after another. It is not what
they get from one day to the next, and the benchmark does not yet measure that case for
Codex: see [the gate](#what-this-means-for-the-gate).

**Instruction files work.** Codex loads `AGENTS.md` from the repository when a session starts.
A file written during one request is in front of the model in the next.

**The switches.** In the configuration Codex is started with: `features.memories: false`, and
`project_doc_max_bytes: 0`, which stops instruction files being loaded.

## What each arm does

| | `no-memory` | `agent-memory` |
|---|---|---|
| Agent's home directory | replaced before every request after the first | kept for the whole sequence |
| Claude Code | auto memory off, instruction files off | as shipped: auto memory on, instruction files loaded |
| Codex | `memories` off, instruction files off | `memories` switched on; instruction files as shipped |
| The repository | carries | carries |

The repository always carries, in every arm: the next request works on what the last one
left. Under `no-memory` that includes an instruction file an agent wrote there. The file
stays, and the agent is not shown it.

Each run's report records, per agent, which mode its memory was in, the environment variables
that set it, and under `agent-memory` the features that were on and the files its memory held
when the run ended (`runs[].arm.agents`).

## The hand-off configuration

In `mixed-handoff` Claude Code does each request and Codex reviews and finishes it. Each agent
keeps its own memory, and nothing passes from one to the other: in the probe, Claude Code
notes the rule and brings it back for the second request, and the rule never appears in
anything Codex is shown. What one of them learned reaches the other only through the
repository. That is the expected behaviour of this baseline and the case an agent's own
memory cannot cover, which is why the configuration is in the benchmark.

## What this means for the gate

The gate (#1391, [GATE.md](GATE.md)) compares Orrery's arms with `agent-memory`, per
configuration. On Claude Code that is a comparison with a working memory and its instruction
file. On Codex, as the arm stands, it is a comparison with its instruction file only, because
Codex's memory has no time to form inside a sequence.

That is the comparison the gate makes, by the owner's decision of 2026-12-01: **Codex runs as
it ships.** The benchmark does not simulate the idle time. A person who runs Codex through Orrery
and makes one request after another gets no memory from it, and that is what Orrery's memory has
to beat there. Simulating the time was considered: ageing the sessions between requests does
make the extraction step run, but the consolidation step that follows is a sub-agent on
another model and was not made to run under a scripted model. If Codex's memory changes (it
forms sooner, or is on by default), the probes above show it on the version that does, and the
first scheduled run on that version starts a new count.

## Not covered yet

- **Hosted models.** Everything here ran against the stand-in model. A real model decides for
  itself what to note and when; these probes say what the agent does with a note, not how
  often a model writes one. Hosted runs wait for the review of how a provider key is kept from
  a run's processes (#1392).
- **More than one model per agent.** Both agents make calls on the side (a session title,
  which Orrery keeps Codex's adapter from asking for since #2507; for Codex also memory extraction
  and consolidation), and Codex asks other models for them
  than the one it is configured with. A report expects one model id to have answered each
  agent, which holds with the stand-in and will need to become one per purpose before hosted
  runs.
- **Windows.** The harness runs on Linux and macOS.

## Moving to another version

Change the agent's `packages` and the `expect` of its versions in its definition, together
with the pins of Orrery's acceptance workflows (a test holds the two together). The change
touches the benchmark's files, so `memory-benchmark-agents.yml` runs the probes on the new
version. If a probe now says something else, the table above, the expectation in
`memory-benchmark-agents.test.js` and, where it changes how an agent is treated, the gate are
updated in the same pull request. Reports made with other versions do not count toward the
same run of passes ([GATE.md](GATE.md), "Three runs in a row").
