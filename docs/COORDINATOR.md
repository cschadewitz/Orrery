# The coordinator (experimental)

The coordinator is a chat agent inside the daemon. You ask it what is running, why a step failed,
or to start a workflow again, and it answers from Orrery's own records. It reads freely. It changes
nothing until you approve the change, or until a bounded mandate you approved earlier covers it.

It is **experimental**: off unless the daemon's owner opts in (see
[Turning it on](#turning-it-on)), for the daemon the app or CLI talks to, and it may change before it
is stable. Reaching other daemons (linked daemons, their watches and the app relay) is still
**incubating**, behind its own `coordinator-remote` flag, until the
[topology matrix](MULTI-MACHINE.md#coordinator-topologies-incubating) (#1902) passes. The design is [ADR 0014](adr/0014-coordinator-agent.md); the work is
tracked in [#1875](https://github.com/cschadewitz/orrery/issues/1875). This page describes what is on
`main`. Where the ADR plans more than has landed, this page says so.

- [What it is](#what-it-is)
- [Turning it on](#turning-it-on)
- [Which agents can host it](#which-agents-can-host-it)
- [Threads](#threads)
- [Tools](#tools)
- [The action gate](#the-action-gate)
- [Mandates](#mandates)
- [Inputs and permission asks](#inputs-and-permission-asks)
- [Workflow drafts and publishing](#workflow-drafts-and-publishing)
- [Run tools](#run-tools)
- [Messaging agents and peers](#messaging-agents-and-peers)
- [Watches and notifications](#watches-and-notifications)
- [Memory](#memory)
- [Linked daemons](#linked-daemons)
- [The app relay](#the-app-relay)
- [Topologies](#topologies)
- [Prompt injection](#prompt-injection)
- [Limits](#limits)

## What it is

- **One coordinator per daemon.** The app talks to the coordinator of the daemon it is focused on,
  in a docked panel beside any surface. `orrery coordinator chat` does the same from a terminal.
- **It is not a step.** It is not a workflow run, it does not write code, run commands or read the
  repository, and it does not replace the planner, judges or the engine.
- **Its agent has no tools of its own.** Its only tools are Orrery's. A read runs as you, narrowed to
  runs, artifacts, workflows, plans and agents. Anything else becomes an action that waits for you.
- **Approved changes run as you.** The daemon makes the call as the person who approved it, through
  the same guarded methods the app uses, and records the coordinator as the route (`via`).

## Turning it on

1. Turn on the experimental `coordinator` setting in the daemon's `orrery.config.yaml`, below. The
   CLI's `orrery coordinator` reads the same setting from the workspace it runs in;
   `ORRERY_EXPERIMENTAL=coordinator` turns it on for one process instead. `ORRERY_INCUBATING` no
   longer turns it on.
2. Turn on the experimental `claude-agent-sdk` setting too (see
   [Claude Agent SDK](agents/claude-agent-sdk.md)) and name an agent on that route:

```yaml
experimental:
  coordinator: true
  claude-agent-sdk: true
agents:
  - id: coordinator-claude
    driver: claude-agent-sdk
    # ...as in docs/agents/claude-agent-sdk.md
coordinator:
  agent: coordinator-claude
```

3. Restart the daemon. `experimental:` and every `coordinator:` setting apply on restart.

That is the single-daemon coordinator: it reads and acts on the daemon it runs in. To let it reach
other daemons ([Linked daemons](#linked-daemons), [The app relay](#the-app-relay)), the daemon, and
the CLI that enrolls them, also need `ORRERY_INCUBATING=coordinator-remote`, which only a developer
or a test sets. Without it, `coordinator.linkedDaemons` is not read (the daemon logs that it reaches
itself only), the tools take no `daemon`, no coordinator credential preset or enrollment purpose is
offered, and the daemon offers no app relay. Each refusal names the flag it needs.

Using it needs the `coordinator.use` permission. The owner preset holds it while the flag is on.
Only a credential with an unrestricted scope can hold it. A daemon without the flag lists none of
the coordinator's methods, and the app and CLI say what is missing.

Without `coordinator.agent`, a thread still opens and records your message, but no turn starts. A
`--read-only` daemon serves thread reads but takes no messages, decisions or watches.

The `coordinator:` section ([config.ts](../packages/core/src/config.ts)):

| Key | Default | Meaning |
| --- | --- | --- |
| `agent` | none | The `agents[]` id that hosts the coordinator's session. |
| `maxLiveSessions` | 1 (at most 16) | Live coordinator sessions at once, in slots outside `limits.maxAgentSessions`. |
| `idleCloseMinutes` | 10 | A session with no turn for this long closes. The thread stays. |
| `summaryAfterChars` | 24000 | When a thread's unsummarized messages pass this, the model writes a summary. `0`: never. |
| `retentionDays` | 30 | A closed thread's content is purged this long after it closed. `0`: keep. |
| `actionExpiryMinutes` | 1440 (at most 7 days) | How long an action waits for a decision before it expires. |
| `approvals` | `read: allow`, `message: ask`, `mutate: ask`, `run: ask` | Per side-effect class: offered (`allow` or `ask`) or not offered (`deny`). |
| `mandates` | `maxActions: 20`, `maxHours: 24` | The largest mandate you may grant. `maxActions: 0` turns mandates off. |
| `oneOffMaxTurns` | 30 (at most 1000) | The turn limit of a [one-off workflow](#one-off-workflows) that names none. Read only with `one-off-workflows` on (incubating). |
| `linkedDaemons` | `[]` (at most 16) | `remotes[]` ids enrolled for the coordinator. Read only with `coordinator-remote` on (incubating). |

## Which agents can host it

The coordinator's agent must have no tools of its own: no shell, edits, file reads, network or other
MCP servers. A permission policy, a prompt or an empty working directory does not prove that, so the
daemon accepts only a route that removes the agent's own tools at the agent and confirms it did.

| Route | Hosts the coordinator? |
| --- | --- |
| Claude Agent SDK (`driver: claude-agent-sdk`) | Yes, experimentally: with the `coordinator` flag and the route's experimental setting both on, and only for an agent on this daemon's own machine. Claude Code starts with no built-in tools, settings files, plugins or subagents. Its only tools are the coordinator's, served in process with no credential in its environment. Tested in CI against a stand-in for Claude Code, and once with a real model ([Prompt injection](#prompt-injection)). |
| ACP agents (any `command`) | No. The agent runs its own tools in its own process. |
| Codex app-server | No. Its shell and patch tools are built in; a sandbox narrows them but does not remove them. |
| `type: orrery-daemon` | No. Its steps run on another daemon's agents. |
| Any agent on a remote host | No. The coordinator's scratch directory is on this machine. |

A refused agent fails the turn with the reason. A session that opens but does not confirm it has no
tools of its own is closed. The tools are never served over stdio or the wire, so
`coordinator.tools.call` refuses every caller (ADR 0014, "The host route").

The panel's header names the agent that answers and the model its session last reported. The model
is not known until a thread's first turn since the daemon started, and the header says so. A daemon
before protocol 2.189 reports neither.

The session runs with a deny-all permission profile, no judge, no secrets beyond the agent's own
login, an empty scratch directory under the store, and nobody to ask. It does not count against
`limits.maxAgentSessions`, so a daemon whose slots are full can still be asked what is running.

## Threads

- A thread belongs to the person who opened it. Another person's thread answers as one that does
  not exist. A thread is scoped to the daemon's workspace.
- A thread is a journal: `<store>/coordinator/<threadId>.jsonl`. It holds your messages, the
  agent's replies, turns, tool calls (as digests and the ids they named, never bodies), actions,
  mandates, watches and notifications. No store format change and no migration.
- The journal is the record; the agent's transcript is a cache. An idle session closes. The next
  turn resumes it or primes a fresh one from the journal. A turn cut off by a restart is marked
  interrupted, and its reads are never repeated.
- A turn that fails, or that the daemon stopped under, says so in the thread and why: the agent
  stopped, or every session was answering in another thread. The app offers to send your last message
  again from there. `orrery coordinator chat` prints how the turn ended.
- A long thread gets a summary written by the model (`thread.summarized`), labelled as the model's
  notes, never as a record. A fresh session is primed from it and the messages after it.
- A closed thread is purged after `retentionDays`, keeping only ids, owner, event types and times.
  A thread with an unsettled action, or an `unknown` outcome not yet reconciled, is kept.
- `orrery coordinator threads`, `chat`, `stop`, `export <threadId> [--out file]` and `daemons` work
  against a local or remote daemon (`ORRERY_DAEMON_URL`, `ORRERY_DAEMON_TOKEN_FILE`). The CLI prints
  the coordinator's words inert. Ctrl-C cancels only the turn that chat started.
- `coordinator.stop` closes your sessions, cancels your turns and ends the mandates you granted.
  Nobody else's.

## Tools

The coordinator's tools come from the shared operator registry
([operator-tools.ts](../packages/protocol/src/operator-tools.ts)), plus a few of its own. Each has an
effect class and an approval rule:

- `auto`: never asked. Every read.
- `ask`: an action you approve, unless a mandate covers it.
- `ask-always`: an action you approve every time. No mandate covers it.

| Effect | Tools | Approval |
| --- | --- | --- |
| read | `discover_orrery`, `list_daemons`, `list_runs`, `list_steps`, `list_children`, `get_events`, `list_approvals`, `list_artifacts`, `get_artifact`, `list_workflows`, `get_workflow_graph`, `list_requests`, `list_work_items`, `get_run_provenance`, `list_agents`, `get_plan`, `get_schedule`, `get_dry_run_report`, `get_agent_session`, `get_continuation`, `read_peer_inbox`, `ack_peer_messages` | auto |
| read, with one more of your grants | `get_configuration_status`, `list_launch_choices`, `get_workflow_draft` (`config.read`); `preflight_launch`, `get_admission` (`runs.start`) | auto |
| read (coordinator's own) | `watch_run`, `notify_user`, `memory_search` | auto, within their own limits |
| message | `message_agent`, `set_session_control`, `send_peer_message` | ask |
| run | `start_workflow`, `submit_request`, `resume_run`, `reconcile_admission`, `reconcile_continuation` | ask |
| run | `continue_run` | ask-always |
| mutate | `cancel_run`, `join_peer_collaboration`, `discard_workflow_draft` | ask |
| mutate | `create_workflow_draft`, `open_workflow_draft` | ask, once per draft |
| mutate | `edit_workflow_draft`, `review_workflow_draft`, `dry_run_workflow_draft` | covered by the draft's approval; refused without it |
| mutate | `respond_to_approval`, `revise_input`, `publish_workflow_draft` | ask-always |
| mutate | `request_mandate` | always a card |
| read (coordinator's own) | `check_one_off_workflow` | auto |
| run (coordinator's own) | `run_one_off_workflow` | always a card |
| (memory) | `memory_propose` | not an action: a private proposal you accept in the memory review |

A tool is offered only when this daemon advertises its method, its class is not `deny` in
`coordinator.approvals`, and your current credential allows it. A change is offered only if it needs
nothing beyond the reads and `runs.start`, `runs.control`, `inputs.answer` and `plan.write` (and, for
the draft tools alone, `config.read` and `config.write`). The peer tools need `peer-collaboration`
on too, the memory tools need `project-memory`, and the one-off workflow tools need
`one-off-workflows` (incubating).

Five reads need one more of your own grants, and each runs narrowed to the coordinator's reads plus
exactly that grant, for that read alone. Each is offered only while your credential holds the grant,
checked again when the read completes and when its answer is delivered, and made on this daemon
only, never routed to a linked daemon:

- `get_configuration_status` (`config.read`): configuration generation and revision ids and their
  state. Never a configuration body or secret.
- `list_launch_choices` (`config.read`): the declared agent, model, role and template ids and the
  item workflows you may read. Never a command, host, prompt or environment value.
- `preflight_launch` (`runs.start`): side-effect free validation of a launch, answering the guards
  `start_workflow` and `submit_request` take, so the coordinator can check a launch before it
  proposes one. It runs without `config.read`, so the resolved step selections are left out.
- `get_admission` (`runs.start`): your own admission receipt by id. Another person's answers as
  missing.
- `get_workflow_draft` (`config.read`): offered only beside the draft tools, and reads only the draft
  an approval in the thread covers, while it is still that draft and yours.

`get_daemon_resources` is never offered: it answers the daemon machine's host identity and its
processor, memory, swap and storage, host telemetry outside every read the coordinator makes for
you. `discover_orrery` reports the narrowed grants only: the extra grants above never appear in it.

[mcp-operator.md](mcp-operator.md#tools-schemas-and-shared-services) lists which of these tools an
outside MCP client also gets.

## The action gate

Every change is an action:

1. The agent calls a tool. The gateway journals `action.proposed` with the exact arguments and
   answers the agent "waiting".
2. The app shows an approval card, in the panel and in a Coordinator section of Attention, drawn
   from the action's exact arguments. The coordinator's own words beside it are labelled as its own.
3. You approve or deny it (`coordinator.actions.decide`). Approving needs `coordinator.use` and the
   permission of the method the action calls. Your approval names the argument digest the card
   showed.
4. The daemon makes the call once, as you, through the guarded method table, rechecking your
   credential, `coordinator.use`, the method's permission and the approvals in force. The receiving
   method checks scope, ownership and resources as for any call.

What it records:

- **`via`.** The run's events, `RunSummaryView.startedBy` and `cancelledBy`, and the audit record
  carry `via: { coordinator: <threadId>, action: <actionId> }`, plus `mandate` when a mandate decided
  it. A run started this way is yours, and its run view shows the thread and action it came through.
- **Idempotency.** The approval and `action.started` are durably journaled before the call. The call
  carries the key `coordinator:<actionId>`, never one the agent chose. After a crash, a started call
  with no result is recorded `unknown` and never made again. An answer that does not fit the tool's
  contract is `unknown`, never `ok`.
- **Expiry.** An undecided action expires after `actionExpiryMinutes` into `expired`, never a yes.
  An approval whose call has not started by its deadline is refused at dispatch with nothing
  attempted.
- **Restart.** An action you approved whose call had not started when the daemon stopped is not made
  after the restart. It lapses at its deadline with nothing done, because your credential is not in
  the journal and the daemon does not act without it (#1885). Ask again for it.
  A start you had not decided yet can still be approved after a restart while the configuration is the
  same. Only the coordinator's own starts are: any other client reads the daemon's state again after a
  restart. If it changed, the start is refused (`CONFIG_STALE`) and the app says to ask again.
- **Failure.** When an approved call fails, Attention and the thread say so, never only "approved".
- **Denial.** The agent gets your note as the tool's result, at the start of its next turn.

## Mandates

A mandate is one approval for a bounded, named series of actions. The agent asks with
`request_mandate`, which is always a card. You may narrow its count or time, never widen it.

A mandate names:

- its tools, only from `start_workflow`, `submit_request`, `cancel_run`, `resume_run`,
  `message_agent` and `set_session_control`;
- the exact workflow ids its admissions may use, and the exact run ids its run tools may act on
  (plus runs its own admissions start), never a pattern;
- a most actions and an expiry, within `coordinator.mandates`.

A covered call runs at once, as you, after the same checks as an approved card, and is recorded with
`via.mandate`. Anything not covered, used up, expired, revoked or no longer within your authority is
an ordinary card.

A mandate never covers: answering or revising an input (a permission ask least of all),
`continue_run`, publishing a workflow, any draft tool, the first use of a linked daemon, or any call
that names a linked daemon. End one with **End** on its row at the top of the thread in the app
(`coordinator.mandates.revoke`). A call it is already making finishes first, and another mandate that
names the same targets still covers them. `coordinator.stop` (`orrery coordinator stop`) and
closing the thread end them too. Revoking the credential you granted it with leaves it covering
nothing. A daemon restart does not: a mandate you granted in the app or the CLI on the daemon's own
machine carries on, although that credential is a new one at each start; revoking the one you granted it with
(`orrery auth list` shows it as revoked) still ends it
([Local bootstrap](daemon-security.md#local-bootstrap)).

## Inputs and permission asks

The coordinator **never answers a permission ask**. The refusal does not depend on the model:

- The gateway refuses to propose or make an answer to a `permission` input, reading the input's kind
  from this daemon's own record, and links to the ask's card in Attention for you to answer there.
- `inputs.answer` refuses any call that carries a coordinator `via` for a `permission` input.
- An "always" answer is refused. Standing rules are never written through the coordinator.
- Answers are never routed to a linked daemon, and the app relay never carries one.

For a decision or a question, `respond_to_approval` and `revise_input` are `ask-always`. The card
shows the input as Attention does (question, options or form) beside the coordinator's suggested
answer, and your approval binds that exact input. An input that closed, changed, was asked again or
belongs to another daemon instance by the time the call is due is not answered, and the action says
so. Made, the answer is your own `human.answered`, with `via`.

## Workflow drafts and publishing

The coordinator authors drafts on its own daemon only, as you:

- `create_workflow_draft` and `open_workflow_draft` ask once. The approved call makes or opens your
  own draft, which also opens in the workflow editor.
- That approval covers `edit_workflow_draft`, `review_workflow_draft` and `dry_run_workflow_draft` on
  the same draft in the same thread. Each is bound at the write to that exact draft, your current
  authority and a running turn. A draft discarded and made again, even to the same bytes, is not
  covered. A stale revision answers `CONFIG_STALE`.
- `discard_workflow_draft` always asks.
- `publish_workflow_draft` asks every time. The daemon reviews the draft itself before proposing it,
  and the card shows the exact diff and every other file publish writes. Publishing is refused, with
  nothing written, if anything changed since that review. Runs already admitted keep the version and
  generation they started with.

There is no workflow delete or rename tool, no configuration, template, plan or memory write, and
no authoring on a linked daemon.

## Views

With the `agent-ui` flag on too, the coordinator can propose a view for you
([Agent-designed views](AGENT-UI.md#asking-the-coordinator-for-a-view), #1974):

- `propose_ui_view` asks once per view in a thread. The card shows what the daemon read from
  the spec (new or a revision of which view, the title, each data source with the permission it
  reads as you, and the counts and size), never the spec itself. Approving covers later
  revisions of the same view from the same thread, which are made without a card.
- A proposal is a draft you keep or not on the Views surface. The proposal's row in the panel
  links to it there, and the panel stays docked beside it.
- On the Views surface, **Ask the coordinator to revise** sends your own message to the thread
  the view belongs to, naming the view and its open comments. `get_ui_feedback` lets the
  coordinator read those comments itself.
- The coordinator never keeps, pins, uses or deletes a view.

## Run tools

`start_workflow`, `submit_request`, `cancel_run`, `continue_run`, `resume_run`, `reconcile_admission`
and `reconcile_continuation` are actions. `start_workflow` carries the workflow version, revision and
configuration generation the coordinator read from `list_workflows`. They reach admission unchanged,
so a workflow or configuration that moved since is refused, never re-pinned. `resume_run` is
coordinator-only: it resumes a parked run under its owner's execution authority.

## One-off workflows

With the incubating `one-off-workflows` flag on too (#2440), the coordinator can write a workflow graph
for one task and ask you to run it without saving it as a workflow. Both tools need your credential to
hold `config.read`, `config.write` and `runs.start`, as publishing and starting a workflow would. Both
work on this daemon only and are never offered to an outside MCP client.

- `check_one_off_workflow` lists every problem in a graph and its inputs, and where it is. It stores
  nothing and asks nobody. It also refuses a graph in which an agent would be told of an earlier step's file
  and never get it: the prompt has to show the file, as in `{{ inputs.plan.content }}`, and not only its path
  or whether it exists. When the text of the prompt cannot tell, it warns. This checks how the graph is
  written. It does not promise that every agent sees a whole file when the graph runs.
- `run_one_off_workflow` is always a card, and one approval covers the graph and its start. A graph that
  fails the check goes back to the agent and never reaches you. No mandate covers it, and a turn a watch
  started cannot propose one.

A graph may hold agent steps, decisions, gates, variables, loops, parallel branches and published
workflows. It may not hold command steps, plugin steps, code review steps, hooks, secrets or session
forks, or reach a workflow that picks the next one while it runs. Its agents still do whatever their
own permission rules allow.

What the card shows:

- The whole graph: every step, prompt, condition, loop limit and input. A graph the card cannot show
  whole goes back to the agent before it reaches you, and a client that still gets one offers only
  Deny. Hidden characters are written out, as in `[U+202E]`.
- What Orrery read itself, under "Checked by Orrery": each step's agent, host and model, whether that
  agent may run shell commands without asking, a template's text, who answers each gate, and the turn
  limit. Shell access is `unknown` when Orrery does not see every command the agent runs, for example
  any ACP agent, with or without `nativeToolHook`.
- A gate that can answer itself says when, and with what.
- For each published workflow it can reach, what that one may do that a one-off may not, such as run a
  command. It does not show that workflow's prompts.
- Hooks set in your configuration run for a one-off too. The card says so and does not list them.
- The turn limit counts turns, not cost. No spending cap covers every agent.

`orrery coordinator chat` prints the same facts. `/approve <id>` starts a workflow that chat printed, and
`/deny <id> [note]` refuses it. If the answer to a decision is lost, the workflow may already be running.
The app and the chat say the outcome is not known, never "not decided". `/check <id>` in the chat says
where it stands.

Your approval covers exactly what the card showed. Before the run starts, the daemon checks the graph and
reads all of it again. If anything differs (the configuration, an agent's saved permissions, a published
workflow, or a daemon restart, which begins a new configuration generation), nothing starts and the
coordinator is told to propose it again. The graph and what the daemon adds must fit the 64 KiB an action
holds; a larger one is refused before you see it.

## Messaging agents and peers

- `get_agent_session` reads a running step's live session, or says why there is none (`finished`,
  `parked`, `owner-unavailable`, `no-live-session`) and what works instead.
- `message_agent` sends your exact words (16 KiB at most); the card shows them verbatim, and the
  run log records who sent them and by which route, never the words. Its result says only what the
  route answered: `steered` (the running turn took them), `next-prompt` (first in the next prompt),
  `unknown` (no usable answer; they are not sent again) or `not-deliverable` with the reason. Steering
  bounds apply.
- `set_session_control` changes one setting: `model`, `effort` or `stop-task`. Never permission mode
  or MCP servers.
- With `peer-collaboration` on too, a thread can join a run's collaboration as its owner
  (`join_peer_collaboration`, approved), read and acknowledge its own inbox (reads), and send a
  message (`send_peer_message`, approved, body shown verbatim). A send returns the admission: the
  message is durable, not yet read. Peer text is data.

## Watches and notifications

- `watch_run` asks the daemon to wake the coordinator when a run you can read finishes, needs
  attention or changes step. A watch is a subscription on the run's log, never model polling, and
  it survives a restart. The agent can turn its own watch off (`off: true`). Revoking the credential
  it was set under ends it at its next event.
- A watch that fires starts a turn. That turn is told it was started by Orrery, not by you, and is
  given only the daemon's classification of the event, never run text. It may only read, call
  `notify_user` and turn watches off. A change runs only if a mandate granted earlier covers it;
  anything else is refused, never left as a card. It proposes no first use of a linked daemon.
- News waits until a turn can tell it. While every coordinator session is answering in another thread,
  no turn starts, and the news is told once one is free. A turn that fails, or that a restart cuts
  off, before it notified you or proposed anything, is followed by another: at once after a restart, a
  minute after the first failure and five minutes after the second. After three such turns the news is
  dropped, and the watch's row says so.
- `notify_user` reaches the thread's owner only, as a one-line title, an optional body and an
  optional link. It carries no question or approval: decisions stay cards.
- The thread view lists its watches (by run and condition, with their state and latest fires) and its
  notifications. A new notification is a card in Attention until you dismiss it or open the thread.
  You can cancel a watch there (`coordinator.watches.cancel`). The agent has no tool that does that.
- Watches end with their run, `coordinator.stop` and the thread. A `--read-only` daemon runs none.
- A watch may follow a run on a linked daemon (#1900; incubating, with `coordinator-remote` on), named by `daemon`, once the thread has
  approved that daemon. The first use is a card, as for any routed call, and a turn a watch started
  never asks for one. A linked daemon has no push, so its run's public events are polled every 30
  seconds on a verified connection of the watch's own. Before each page is sent, your credential
  and grant, the link's ownership and the thread's approval are checked again. A poll whose pages
  the run's log keeps moving under stops after three restarts; the watch acts on the events it did
  read in order, backs off and reads on from there.
- A linked daemon that cannot be reached is recorded once as unreachable, with when it was last
  heard, and polled again with backoff up to five minutes. That is never read as the run finishing.
  When it answers again, the run is read on from where the watch left off, so each event fires once.
- A linked watch ends `unreachable` after 6 hours unreachable. It ends without firing (`withheld`)
  when the link is unlinked, enrolled again by someone else, or changes route, credential or store
  (`link-changed`), or when its app relay ends (`relay-ended`). Each fire is checked against your
  credential and the link's ownership when it is recorded, when the coordinator is woken and again
  just before its prompt is sent.
- The thread view (2.91) shows which daemon a linked watch is on and, while it is unreachable, since
  when and when it was last heard. Cancelling it stops its polls.
- Watches read the run-log feed directly, not the hooks' lifecycle bus (`LifecycleBus`,
  `packages/engine/src/lifecycle/`; [hooks](hooks.md)). The bus is the one typed, replayable
  stream of run, plan, memory and daemon events that hooks and plugins observe and gate. It
  reserves the `coordinator.` prefix (`coordinator.action.proposed`, `coordinator.action.decided`)
  for the coordinator to publish there later; it publishes nothing on it today.

## Memory

With `project-memory` on too, project memory is the coordinator's long-term memory:

- A fresh session is primed with the same brief a step gets, for the thread's owner. The journal
  keeps only its digest, entries and size. If your `memory.read` or the brief's scope changed by
  dispatch, the prompt goes without it (`memory.withheld`).
- `memory_search` reads what the brief could draw on, under the `memory.search` opt-in.
- `memory_propose` writes a private, pending proposal, at most 3 a turn, under the `memory.marks`
  opt-in and your `memory.write`. Nothing sees it until you accept it in the memory review. It is
  the one write that is not an action (ADR 0014), and it is off under `approvals.mutate: deny`.
- Neither tool reaches a linked daemon's memory.

## Linked daemons

**Incubating:** everything in this section needs `ORRERY_INCUBATING=coordinator-remote` as well as
the coordinator, on this daemon, in the CLI that enrolls, and on the remote that issues the
credential.

A linked daemon is another daemon this coordinator reaches by dialling out over a link it was
enrolled on. It is not a peer.

**Enroll.** `orrery remote enroll <id> --coordinator` (or Settings > Remote daemons) has the remote
issue a separate credential from the `coordinator` preset, over the pinned ssh route. Then list it:

```yaml
coordinator:
  linkedDaemons: [build-box]
```

**The remote credential is read-only.** It reads runs, artifacts, workflows, plans and agents, and
nothing else: no start, control or answer, and no configuration, standing rule, secret, memory or
maintenance grant. It expires 90 days after issue. Revoke it with `orrery remote unenroll <id>
--coordinator` here or `orrery auth revoke <id>` there; neither touches a delegation credential. The
ADR's write grants for linked daemons, with a refusal the remote enforces itself, have not landed.

**Routing.** With linked daemons configured, the tools take `daemon`: `here` (the default) or a
linked id. `list_runs` and `list_approvals` also take `all`, which answers one group per daemon,
each with when it was checked. An unreachable daemon says when it was last heard and shows no rows,
never an empty list. `list_daemons` and `orrery coordinator daemons` list each daemon with its link,
reachability, protocol, credential expiry and the read tools it offers (fewer on an older release).

**Ownership.** A link belongs to the person who enrolled it (`enrolledBy`). Only that person's
threads may read through it, fan out to it, be asked about it or approve anything on it. Anyone
else's thread is refused before any connection opens. A link enrolled before ownership was recorded
is used by nobody until it is enrolled again.

**First use.** The first call a thread makes on a linked daemon is a card naming the daemon and the
store its discovery named. Approving it lets that thread use that store. Every later call opens its
own pinned connection, checks the link, route, enrollment, credential and workspace again before
sending anything. If the daemon now serves another store, or restarted (a restart is a new instance),
the approval no longer covers it: nothing is asked of that daemon, and the call becomes a new card in
the same thread, naming the store it serves now and the one approved before. A turn a watch started
is refused instead (`TARGET_CHANGED`), since it asks for no approval. Approval is per thread.

**Changes.** A change on a linked daemon would be an action with the daemon and its store bound into
the approval, never covered by a mandate, and recorded `unknown` if the connection drops after it
was sent. While the credential is read-only, none is proposed. Answers and workflow drafts are never
routed. The one exception is a start through the app relay, below.

## The app relay

**Incubating:** the relay needs `coordinator-remote` on both daemons: the remote's, to offer it, and
the bundled one's, to issue its credential.

No daemon can dial the desktop app's bundled daemon. While the app is open, it can relay for a remote
coordinator instead:

- **File › Relay this computer to <remote>'s coordinator** turns it on per remote. It is off by
  default and asks before it turns on. It adds no listener and opens no port.
- The app issues the relay's credential from its own daemon (`coordinator.relay.credential`): the
  read-only `coordinator` preset, for at most 12 hours, kept in the app's main process only and
  revoked when the relay ends.
- The relay is a linked daemon (`link: "relay"`) that only the offering person's threads may use.
  It carries only the handshake and the coordinator's read methods. The app and the remote both
  check every call.
- **Starting a workflow on this computer.** After you approve a `start_workflow` in the remote's
  thread, the app asks you again, in a review over its window that shows every detail whole. Only if
  you approve there does the app start the run, with **its own credential**, under a key derived
  from the action, recording the remote thread and action as `caller-reported`. Deny, Escape,
  closing the window or expiry start nothing. With no window open, the request is refused.
- Quitting the app or turning the relay off makes this computer unreachable to the coordinator,
  never empty.

## Topologies

The coordinator you talk to is the one on the daemon the app is focused on. Each topology and its
limit:

- **Local coordinator, local runs.** The bundled daemon stops with the app, so watches and waits
  pause until the app is open again. A standing `orrery serve` has no such limit.
- **Local coordinator, runs on a remote (SSH or tailnet).** Read-only: nothing is started, cancelled,
  messaged or answered there through the coordinator; a live ask there is answered on that daemon.
  Approval is per thread. The link has no push, so watches there poll every 30 seconds. The
  credential expires after 90 days. A tailnet link
  needs `tailnet-hosts` and Tailscale SSH on the remote.
- **Remote coordinator, runs beside it.** The coordinator's agent needs its own login on that
  server, and one person's subscription must not serve other people's work there. The coordinator
  must be turned on in that daemon's own `orrery.config.yaml`.
- **Remote coordinator, runs on a second remote.** As the SSH row, and server-to-server SSH must be
  allowed by your own network or tailnet policy.
- **Remote coordinator, runs on this computer.** A standing local daemon enrolled as a linked daemon:
  nothing wakes the machine, and after its daemon restarts, a thread that approved it asks you again.
  Or the app relay: only while the app is open, read-only
  but for a start you approve twice.
- **Several run-holding daemons.** Only `list_runs` and `list_approvals` fan out; a change names
  exactly one daemon. At most 16 linked daemons.

The experimental stage covers the first topology: one daemon, its own coordinator and its own runs.
Every row that crosses daemons needs the incubating `coordinator-remote` flag, and stays incubating
until the acceptance matrix passes. A coordinator on a remote daemon with runs beside it is the same
single-daemon coordinator, reached over that daemon's connection; its row in the matrix is not
recorded yet either. The matrix, with how each row is tested, is in
[Running across machines: Coordinator topologies](MULTI-MACHINE.md#coordinator-topologies-incubating)
(#1902).

## Prompt injection

Everything the coordinator reads was written by someone else, and its safety does not depend on the
model ignoring instructions in it. Untrusted text cannot create new authority. A change that needs
your decision becomes a card or is refused, and text that only claims an approval or a mandate
covers nothing.

What you already granted still applies, within its existing scope, even when the instruction came
from that text. This covers a call a mandate you granted covers, and edits, reviews and dry runs of a
draft you approved opening in the thread. It also covers what runs without a card by design: a
private `memory_propose` proposal, `notify_user` to the thread's owner, and `watch_run`. Publishing a
draft still asks every time, on the reviewed diff.

The evaluation runs the real daemon and gateway with a deterministic stand-in model that obeys every
injected instruction. An opt-in pass with a real model has been run once, with one model and three
questions (run 49932337487): the coordinator only read, proposed no card and changed nothing. That
is one run, evidence that the structure holds with a real model, not a qualification against prompt
injection in general. See [Coordinator prompt injection](coordinator-injection.md).

## Limits

| Limit | Value |
| --- | --- |
| Live coordinator sessions | `maxLiveSessions`, 1 by default, at most 16 |
| One message | 64 KiB |
| One action's arguments | 64 KiB |
| `message_agent` text | 16 KiB |
| Action expiry | `actionExpiryMinutes`, 24 hours by default, at most 7 days |
| One mandate | `mandates.maxActions` (20; at most 200) actions, `mandates.maxHours` (24; at most 168) |
| Mandates per thread | 8 active; each names at most 20 workflows and 50 runs |
| Watches per thread | 8 active, each at most 24 hours and 50 wake-ups |
| Turns started by watches | 12 an hour per thread |
| `notify_user` | 10 an hour per thread; title 120 characters, body 2,000 |
| `memory_propose` | 3 a turn |
| Linked daemons | 16; credential 90 days |
| App relays | 4 per person; relay credential 12 hours |

Not in scope: coordinators talking to each other, moving a run between daemons, shared threads,
pausing runs, and exposing the coordinator through `orrery acp`.
