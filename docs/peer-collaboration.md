# Peer collaboration (incubating)

This page is for workflow authors and operators who want agents working on the same request to
message each other, and for contributors building the feature. Peer collaboration is
**incubating** and under construction on the `feature/peer-collaboration` branch: nothing here
works yet in a release, and everything is off unless the CLI and the daemon run with
`ORRERY_INCUBATING=peer-collaboration`. The design is [ADR 0013](adr/0013-peer-mailboxes.md);
the work is tracked in #1853.

> **Skeleton.** Pull request 0 adds the contract only. Each section below names the workstream
> pull request that fills it in.

## What it does

Agents working at the same time inside one request find each other and exchange short, durable
messages, without a person relaying them. Orrery stores every message before telling the sender
it was accepted, delivers it at least once, and shows operators where each message is. No model
is involved in any delivery decision.

## Turn it on for a workflow

Three things are needed, each refused (never ignored) while the `peer-collaboration` flag is off.

**1. The configuration names the groups and the workspace's limits** (`orrery.config.yaml`):

```yaml
collaboration:
  groups:
    build-team: { maxParticipants: 8 } # open participants one scope may hold in this group
    reviewers: {} # maxParticipants defaults to 8; at most 64
  limits: { ttlMs: 3600000, maxBodyBytes: 16384, mailboxDepth: 64 } # any limit, within its ceiling
```

A workflow may use only the groups named here. Sharing a workspace, a parent run or an agent
grants nothing. Every limit has a default and a ceiling (`packages/core/src/peers/limits.ts`).
The section is read only with the flag on, like `memory:`.

**2. An agent node joins one or more groups:**

```yaml
nodes:
  api:
    type: agent
    collaboration:
      group: [build-team, reviewers] # one name, or a list of at most 8
      can: [discover, send, receive]
      inboxTurns: 1 # extra inbox turns per step visit; default 1, 0 turns them off
      steer: false # accept steer messages into a running turn; default off
      limits: { mailboxDepth: 16 } # lowers a workspace limit for this node; never raises one
```

The resolver checks every node at load, at draft validation, at launch preview and at launch, and
names the field of each problem. It refuses:

- any `collaboration` while the flag is off;
- a code review or command step, which has no prompt turn;
- a group the configuration does not name, and a group or action listed twice;
- `inboxTurns` above the effective limit, or above 0 on a node that cannot `receive`;
- `steer: true` without `receive`, or when the effective `steersPerStep` is 0.

The effective limits are the defaults, then the workspace's, then the node's own `limits`.

A launch records what it resolved in the run's provenance as `provenance.collaboration`: a digest
of the resolution (groups, actions, inbox turns, steering, every effective limit and each group's
participant bound) and each collaborating node's settled selection. A child run (a subworkflow)
records its own.

**3. The run owner's credential holds `peers.use`.** The owner preset includes it while the flag
is on. For another credential, use `orrery auth issue <principal> --peers` or
`--permission peers.use`. Every way of issuing it is refused while the flag is off. A stored grant
counts only while the flag is on, and rotation copies it without making it live. See
[daemon security](daemon-security.md#principals-permissions-and-scopes).

## Participants and groups

_Filled in by pull request A4 (#373)._ Scope (one root run and every run under it), groups,
participant addresses and generations, presence.

## Messages and delivery states

_Filled in by pull request A5 (#375)._ The eight delivery states, idempotency, ordering, expiry,
cancel, the at-least-once window, and every limit with its default (`packages/core/src/peers/limits.ts`).

## How agents send and receive

_Filled in by pull requests B2 to B5 (#376), A6 and A7 (#1855)._ The five tools (`peers_list`,
`peer_send`, `inbox_read`, `inbox_wait`, `inbox_ack`), which agents get them and how, checkpoint
delivery and inbox turns, and what an agent that cannot take Orrery's tools gets.

| Route | How the tools arrive |
| --- | --- |
| ACP with MCP over ACP | `orrery-peers` local server through the MCP relay |
| ACP without MCP over ACP | the `orrery mcp --toolset peers` stdio shim (#1855; held, see below) |
| Claude Agent SDK | the in-process `orrery` server |
| Codex app-server | the `orrery` dynamic tool namespace |

### The stdio shim's credential is visible to the agent

An ACP agent starts the MCP servers it is given in `session/new` itself. So the stdio shim's
environment, including its session token, reaches the agent process and anything that process
runs. Redacting the token from Orrery's own logs does not change that. Treat the token as
agent-visible. Its reach is bounded:

- **What it can do:** the peer toolset of one participant and nothing else. It lists that
  participant's tools and calls them, under the same checks as every other route: the run
  owner's live `peers.use`, the participant's grant and its generation. It is refused on `/rpc`,
  on `/socket`, for every other method, from anything but loopback, and from a browser.
- **When it works:** until the session opens, it can only list tools. After that, it works only
  for the generation that open reserved, and only during that session's live turns. An answer is
  never given to a later turn.
- **When it ends:**
  - The participant's next generation or close revokes it, and so does a failed or cancelled
    open, or no listing made with the token within the wait. A revoked token also ends any call
    still in flight, with nothing disclosed.
  - It expires ten minutes after its last renewal.
  - A daemon restart ends every token.

The listing the session waits for is readiness only. It shows that a process holding the bearer
reached the expected endpoint, not that the shim binary made the call, and it says nothing of
the shim's isolation from the agent.

So the agent can do with the token what it can already do with its own peer tool calls, from
any process it starts, for as long as its step's session lives. It cannot do anything more.
Offering the shim is held (`relayLocalOnly.stdioFallback` is off, and nothing sets it) until
this boundary is reviewed. Until then, such an agent gets checkpoint delivery only. The
alternative is a launcher that hands the token over outside `session/new`. That does not
remove this exposure: the agent starts the shim, so whatever lets the shim in can be read by
the agent.

## Steering

_Filled in by pull request B7 (#1854)._ A message marked `steer` reaches a running turn only where
the recipient node set `collaboration.steer: true` and its session has a native steer; otherwise it
is delivered at the next checkpoint.

An operator can steer such a step too: `peers.steer` (`{ runId, stepRunId, text }`, protocol
2.103) needs `runs.control` on the run, is audited as a mutation (never with its text), and goes
through the same live delivery as a peer's steer, with the same per-step and per-minute bounds.
Guidance held for the step's next prompt (`queued-for-checkpoint`) counts against those bounds just
as guidance steered into the turn does, and shares them with the step's peer steers; only guidance
that went nowhere gives its share back. Over the bounds an operator's guidance is refused. It
answers `steered`, `queued-for-checkpoint` or a refusal; a step this daemon is not driving is
`RUN_STATE`.

On the Claude Agent SDK route the text lands at the running turn's next tool boundary, through
Orrery's own `PostToolUse` hook. The native evidence (below) shows a real Claude Code handing it to
the model with the result of an Orrery MCP tool call, in the same turn.

## The coordinator as a participant

_Incubating behind both `peer-collaboration` and `coordinator` (#1890, protocol 2.104)._ A person's
coordinator thread can join a run's collaboration as that person: a participant with binding kind
`principal`, which receives by `pull`. Agents see it in `peers_list` as `Coordinator`, and message
it like any peer.

- **Joining and sending are approved actions.** `join_peer_collaboration` names a run and groups its
  agents already use; `send_peer_message` shows its body on the approval card exactly as it will be
  sent. Each runs as the person who approved it, with `via` naming the thread and action, and is
  audited. A mandate never covers either. A coordinator message is never `steer`.
- **Reading is a read.** `read_peer_inbox` returns the thread's messages with a fixed notice that
  their text is data; `ack_peer_messages` acknowledges them. Nothing a peer writes can approve, grant
  or answer anything, and the coordinator never answers a permission ask.
- **A batch stays readable until it is acknowledged.** A read first returns the thread's received,
  unacknowledged messages again, under the same ids and flagged `redelivery` (possibly seen before).
  Only when there are none does it take the next waiting messages, which become `received` before
  the read answers. So nothing is settled when the result is delivered: if the answer is refused or
  withheld after the read (a gateway check, the turn or session ending, the journal write failing,
  the coordinator service's last authority check), or the daemon goes away after journaling it, the
  same thread's next read returns the same batch, and `ack_peer_messages` retires it. Acknowledging
  is idempotent: an id already acknowledged answers acknowledged again; an id never handed to the
  thread is not acknowledged. No other thread or person can read or acknowledge the batch. A replay
  writes nothing and spends no delivery attempt, so it can repeat as often as the thread reads; the
  bound is the batch itself, since new messages are taken only once every earlier one is
  acknowledged (a coordinator that never acknowledges keeps seeing that batch, while newer messages
  wait as pending and expire on their time to live). `received` records the daemon's side of the
  hand-off; it is not proof that the model read it. A step participant's receipt is unchanged:
  exactly once, never replayed.
- **Only as its owner.** The participant is derived from the caller and the thread the daemon names,
  never from the call's arguments. Another person's thread, a closed thread or a call with no thread
  is refused as a missing participant.
- **Its grant is `peers.participate`** (the owner preset with both flags on), read again at every
  operation with `runs.read` on the run; revoking it closes the participant as `revoked`.

`peers.participants.list` lists such participants under `principals`, apart from the step rows.
A principal participant whose run has ended is closed at the daemon's next restart; until then its
undelivered messages expire on their time to live.

## Delegated and remote agents

_The bridge's mechanism is filled in by pull request B6 (#376)._ What an operator needs to know
about where things live:

- **One mailbox per request, on the root run's daemon.** Every message in a run tree is stored
  by the daemon that drives the root run, in that run's journal, whatever machine the agents run
  on. Read and cancel there: `orrery peers ... --host` names that daemon.
- **Agents on an SSH host** (`hosts:` in `orrery.config.yaml`) use the same mailbox as local ones.
  Their tools reach the daemon through the SSH connection the step already uses. Nothing extra is
  exposed on the host, and the participant's capability token is never written to its workspace.
- **Agents in a run delegated to another daemon** join through the delegation bridge. They show
  as participants with `bridgedFrom` (the other daemon's workspace). A message a remote agent sent
  shows as `forwarding` until the root's daemon admits it. If the tunnel drops, deliveries to remote
  agents wait as `pending` and resume when it returns. A remote daemon that refuses one makes
  it `undeliverable` (`bridge-refused`).
- **The app** reads whichever daemon it is connected to. For a delegated run, open the root run on
  the daemon that started it to see the whole conversation.

See [Running Orrery across machines](MULTI-MACHINE.md#peer-collaboration-across-machines-incubating).

## Inspect and cancel

An operator reads peer collaboration through the daemon (protocol 2.100). Each read needs
`runs.read` on the run, and names any run of the tree: the daemon answers for its root run's
scope. A run, participant or message the caller may not see answers exactly as one that does not
exist. Reads never wake an agent or change a delivery.

```sh
orrery peers list <runId>                         # participants: presence, delivery mode, generation, queue
orrery peers messages <runId> [--participant <id>] [--state pending|claimed|received|...]
orrery peers show <messageId> --run <runId>       # one message with its body
orrery peers cancel <messageId> --run <runId>     # cancel its deliveries not yet received (2.101)
```

- **Participants** show presence (`listening`, `busy`, `idle`, `disconnected`, `terminal`,
  `unknown`), the delivery mode the open session supports (`tools`, `checkpoint`, `none`), whether
  the node accepts steer messages, the generation, and the queue: live deliveries and the oldest
  one's age. A queue this daemon cannot see (a run another process drives) is `unknown`, never 0.
- **Messages** list metadata and each recipient's delivery state, attempts and reason. Bodies
  appear only in `orrery peers show`, and artifact references only to a caller with
  `artifacts.read` that may read the run the artifact is really in (and the run the reference
  claims, if it names one). A withheld reference is still counted: `artifactRefCount` is the
  message's own in the list and in `show` alike, so a caller who may read only part of a run tree
  learns that a reference was withheld, never which artifact or run it named. `received` is
  receipt and `acknowledged` is the agent's `inbox_ack`; neither means the agent agreed.
- **`peers.changed`** tells a subscribed client that a run tree's peers changed. It names no
  participant or message; the client reads again.

**Cancel** (protocol 2.101) stops every delivery of a message that has not been received yet,
as an operator: it needs `runs.control` on the run tree's root, since a message belongs to the
whole tree's mailbox (naming a child run reaches the same messages and needs the same grant). It is not offered by a `--read-only` daemon, and
is written to the audit log. Receipt wins a race. A delivery that reached the agent first stays
`received`, and cancel never takes a message back from an agent that has it. Cancelled deliveries
say `cancelled` by `operator`. When nothing is left to cancel the daemon answers `PEER_STATE`
with each delivery's state.

Peer methods refuse with the codes in `PEER_WIRE_ERROR_CODES` (`@orrery/protocol`), such as
`PEER_NOT_FOUND`, `PEER_STATE`, `PEER_FORBIDDEN` and `PEER_LIMIT`. A client branches on the
code, never on the message. A run the credential cannot read stays `RUN_NOT_FOUND`.

In the app, a run whose daemon serves these reads has a **Messages** tab in the docked panel on
Runs, beside the artifact. It lists the run's participants (presence, how each takes messages,
its queue) and its messages in the daemon's order, up to 200, each marked with its least settled
delivery. The tab shows only that first page: with more, its count reads "First 200 messages"
and there is no next-page control yet. Until there is, read the rest with
`orrery peers messages <runId> --cursor <cursor>`, or narrow the tab to one participant.
Press a participant to see only its messages. `J`/`K` move through the list and `Enter` (or
**Open message**) opens one in place, with its body framed as another agent's words and every
recipient's state and reason. With cancel served and a delivery still pending, **Cancel
undelivered** arms first (Keep, then ✕ Confirm cancel) and the result is said in the live
region. If the call itself fails before the daemon answers, the tab says the outcome could not
be confirmed, reads the message again to show where each delivery is, and never sends the cancel
a second time on its own. A step that joined a peer group shows a **Peers** strip in its
detail; **Open messages** opens the tab on that step's agent. The tab re-reads on
`peers.changed` and on reconnect, says "Not live" with the time of what it shows while the
connection is down, and says newly arrived messages once in the live region. With the flag off
the daemon lists none of the reads, and neither the tab nor the strip appears.

## Limits

Every bound has a default and a ceiling no configuration may raise it past
(`packages/core/src/peers/limits.ts`). Set them under `collaboration.limits`. A refusal names the
limit it hit (`PEER_LIMIT`, `details.limit`). Defaults are conservative on purpose: two agents can
answer each other indefinitely, and only these bounds stop it.

| Limit | Default | Ceiling |
| --- | --- | --- |
| `ttlMs` (a message's life unreceived) | 1 h | 24 h |
| `maxBodyBytes` | 16 KiB | 64 KiB |
| `maxArtifactRefs` | 8 | 32 |
| `mailboxDepth` (live deliveries per recipient) | 64 | 1024 |
| `sendsPerMinute` (per participant) | 30 | 600 |
| `maxFanOut` (recipients per message) | 8 | 32 |
| `maxDeliveryAttempts` (claims before `failed`) | 5 | 20 |
| `maxMessagesPerScope` (per request, ever) | 5000 | 100000 |
| `claimTtlMs` (an unconfirmed claim lapses) | 2 min | 30 min |
| `idempotencyRetentionMs` | 24 h | 168 h |
| `inboxWaitDefaultMs` / `inboxWaitMaxMs` | 1 min / 5 min | 5 min / 5 min |
| `maxBatchMessages` / `maxBatchBytes` (per read) | 16 / 64 KiB | 64 / 256 KiB |
| `inboxTurns` (extra turns per step; 0 is off) | 1 | 3 |
| `steersPerStep` / `steersPerMinute` (0 is off) | 3 / 2 | 10 / 10 |

## Recovery

What to look at when a conversation goes wrong, and what to do. Start with
`orrery peers list <runId>` (who is there, how each receives, the queue) and
`orrery peers messages <runId> --state <state>`, or the Messages tab beside the run.

| You see | It means | Do |
| --- | --- | --- |
| A delivery stays `pending` | The recipient has not taken it. Check its presence: `busy` and `idle` agents take messages at their next prompt (checkpoint) or the next time they read their inbox, `disconnected` has no live process, and `unknown` means another process drives the run. A node with `inboxTurns: 0` never gets an extra turn for it. | Wait, or let it expire at `ttlMs`. Cancel it if it is no longer wanted. |
| `claimed` for a long time | The recipient's session took it and has not confirmed it. After `claimTtlMs` the claim lapses back to `pending` and the next delivery is marked as a possible duplicate ("possibly twice"). | Nothing; this is the at-least-once window. |
| `undeliverable` (`recipient-closed`) | The recipient's step ended before it took the message. | Re-send to a participant that is still open, if it matters. |
| `undeliverable` (`revoked`) | The run owner lost `peers.use`; every one of its participants closed. | Restore the permission for new runs; closed participants do not reopen. |
| `failed` | The delivery was claimed `maxDeliveryAttempts` times and never confirmed: the recipient's session keeps dying while holding it. | Look at the recipient step's log. |
| `expired` | Nobody took it within `ttlMs`. | Nothing; raise `ttlMs` for slow workflows. |
| `PEER_LIMIT` with `details.limit` | A bound was reached: often `mailboxDepth` (a recipient is not reading) or `sendsPerMinute` (a loop). | Cancel the backlog, then fix the reader or lower `inboxTurns`. |
| Two agents keep answering each other | Each answer starts a new turn for the other. | `orrery peers cancel` the pending messages, then cancel the run or one step. Lower `sendsPerMinute` and `inboxTurns`. |
| A wrong message was sent | Nothing has taken it, or someone has. | `orrery peers cancel <messageId> --run <runId>` (or Cancel undelivered in the app) stops every delivery not yet received. One already received stays received, and an agent cannot be made to forget it. |

**After a crash or a restart.** Messages and delivery states are in the root run's journal, and a
restarted daemon reads them back. A session that died while holding messages had claimed them.
Those claims lapse, and the step's next attempt (a new generation of the same participant)
receives the messages again, marked as possibly delivered twice. The old attempt can no longer
confirm or acknowledge anything. A retried turn that sends the same message again reuses its
idempotency key, so the message is admitted once.

**Turning it off.** Without `ORRERY_INCUBATING=peer-collaboration`, the daemon serves none of the
peer methods, agents are offered no peer tools, and the app shows no Messages tab. Journals stay
on disk untouched.

### Evidence

The five-agent proof (#1856, `packages/testing/src/five-agents.ts`) runs five agents through a
question, two answers and a report to all. The five are two visits of one agent, a checkpoint-only
agent later replaced by a session using the shim, an SSH-host agent and a delegated one. A seeded
driver injects these faults:

- a replayed send;
- a killed sender, and a recipient killed mid-claim;
- revocation;
- expiry;
- cancel during delivery;
- a full mailbox;
- a steer;
- a daemon restart, which needs a durable journal;
- a dropped tunnel, which needs the delegation bridge.

Every case is required. Each run records, per case, `passed`, `failed` or `skipped` with the
reason, and every invariant it checked. A run is `failed` if any invariant broke, `incomplete` if
it skipped a required case, and `passed` only if every case ran and held. Today a run without a
durable journal and the bridge is `incomplete`: it lists the restart and the dropped tunnel as
missing.

This is **fixture evidence** (level `synthetic`): the driver calls the mailbox service directly.
It is not a native five-agent qualification of an installed Orrery. Real agents are the `native`
level below.

A second run, level `durable` (`packages/daemon/test/peers-five-agents-durable-1856.test.ts`),
drives the same cases over the JSONL mailbox journal, restarting the service over it, with the
delegate behind the delegation bridge and its tunnel dropped and restored; it reaches `passed`.
It still calls the service directly, not real agents.

A third run, level `native` (`packages/cli/test/peers-native-1856.test.ts`, the **Peers native**
workflow), calls no service at all. A real `orrery serve` runs with the flag on. One workflow puts
five agent steps in one collaboration group, and each step is a real Claude Code process on the
Claude Agent SDK route. Each agent makes its own peer tool calls through Orrery's in-process
`orrery` server. A scripted stand-in answers for the model, so the run needs no account or key.
In that run:

- one agent asks another a question and sends the same send again under the same key, so the
  second send is a replay;
- the second agent waits with `inbox_wait`, then reads, acknowledges and replies;
- a third agent never reads its inbox and gets a report at the checkpoint, in an inbox turn
  Orrery composes;
- an operator steers the replying agent with `peers.steer` while it waits inside its turn
  (`collaboration.steer: true`);
- a sender's third message is refused at the recipient's mailbox depth;
- a note expires;
- an operator cancels a message before it is read;
- the daemon is stopped while an agent holds a claim, then started over the same store, and after
  an effect review and `runs.resume` the agent's next generation receives the message again as a
  possible redelivery.

That covers seven of the eleven required cases. The other four are recorded as skipped, with
why, so the run is `incomplete`:

- a killed sender: killing an agent process fails its step;
- revocation: a local owner's `peers.use` cannot be revoked mid-run;
- the shim: it is not offered to any agent yet;
- the dropped tunnel: there is no second daemon in this run.

Native evidence shows what Orrery and a real agent program do. It does not show how a real model
behaves: the stand-in follows a script and never decides whether or when to use a tool, so it
says nothing about whether a model reads, answers or ignores its peers. It covers one route only.

| What | `synthetic` / `durable` | `native` |
| --- | --- | --- |
| The mailbox contract: send, replay, claim, receipt, acknowledgment, cancel, close, a new generation, expiry and the mailbox limit | Yes, against the service (in memory, or the JSONL journal) | Yes, through a real daemon, for replay, receipt, acknowledgment, cancel, close, a new generation, expiry and the mailbox limit |
| The daemon's reads and `peers.changed`, for an owner, a reader and a stranger | Yes, by `packages/daemon/test/peers-five-agents-1856.test.ts` | Reads as the daemon's owner only |
| Real agent processes calling `peers_list`, `peer_send`, `inbox_wait`, `inbox_read` and `inbox_ack` | No | Yes: Claude Code on the Claude Agent SDK route. No ACP agent and no Codex app-server |
| Checkpoint delivery in an inbox turn | No: the driver claims with `via: checkpoint` | Yes: the message reached the model in the prompt Orrery composed |
| Steering into a live turn | No: the driver changes the delivery path, not a real session | Yes: the `peers.steer` text reached Claude Code's model beside the result of its next tool call, in the same turn (Orrery's `PostToolUse` hook, after an MCP tool) |
| A daemon restart over the durable journal | `durable` only: the service is rebuilt from the file | Yes: `orrery serve` stopped and started over the same store; recovery and resume by an operator |
| The `orrery peers-mcp` shim | No: only the participant's registration changes | No: the shim is held |
| The SSH tunnel to a host agent | No: the SSH worker is registered like a local agent | No |
| The delegation bridge to a second daemon, and a dropped tunnel | `durable` only, between two services | No |
| A real model's behaviour | No | No: a scripted stand-in plays the model |

The widened **Two daemons** workflow does not run any of these. **Peers native** runs the native
proof on pull requests into `main` that touch peer code, and on demand. It keeps the evidence and
the rendered report as an artifact and in the job summary. To produce the reports:

```sh
ORRERY_PEER_EVIDENCE=/tmp/peer-evidence.json pnpm exec vitest run packages/testing/test/five-agents-1856.test.ts
node tools/peer-evidence-report.js /tmp/peer-evidence.json --out peer-evidence.md
# native: needs `pnpm run build` and a Claude Code binary (claude-sdk-acceptance.yml pins the version)
ORRERY_PEER_EVIDENCE=/tmp/peer-native.json ORRERY_CLAUDE_SDK_CLAUDE=/path/to/claude \
  pnpm exec vitest run packages/cli/test/peers-native-1856.test.ts
node tools/peer-evidence-report.js /tmp/peer-native.json --out peer-native.md
```

The report checks the evidence's structure before it renders anything, and judges each run's
status from its results rather than trusting the recorded one. It refuses, with no report and a
non-zero exit, a run that records a case twice, whose recorded status disagrees with its results
in either direction, or whose recorded missing cases are not the ones its rows leave unrun. It
states the level first, then each seed's status, each required case with how many runs passed,
failed or skipped it and why, where each delivery ended and every invariant. It exits 0 only when
every run passed, 1 when one failed and 3 when none failed but one is incomplete. Its figures state the test's size and make
no latency promise.

## For contributors: the contract

| What | Where |
| --- | --- |
| Ids, scope, participant, envelope, delivery states, limits, error codes, journal events, the reducer's signature, the capability token, tool arguments, `PeerService` | `packages/core/src/peers/` |
| Address and digest derivation (`node:crypto`) | `packages/core/src/peers/address.ts` |
| `PeerToolHandlers`, tool descriptions, fixed refusal texts, the delivered-message notice | `packages/agents/src/peer-tools.ts` |
| Wire views, method params and results, `peers.changed` (reads registered at 2.100) | `packages/protocol/src/peers.ts` |
| The operator read model over `PeerService` | `packages/daemon/src/peers-model.ts` |
| `orrery peers` | `packages/cli/src/commands/peers.ts` |
| The five-agent proof and its seeded faults | `packages/testing/src/five-agents.ts` |
| The native proof (real daemon, real Claude Code, stand-in model) | `packages/cli/test/peers-native-1856.test.ts`, `.github/workflows/peers-native.yml` |
| The evidence report | `tools/peer-evidence-report.js` |
| The app's Messages tab, step strip, their model and hooks | `packages/app/renderer/src/peers/` |
| Delivery and presence words and glyphs, `peer` and `message` id kinds | `packages/design/semantics.json` |
| An in-memory `PeerService` for tests | `FakePeerService` in `packages/testing/src/peers/` |

Protocol minors for this work are reserved on the branch as 2.100 to 2.105 and renumbered above
`main` when the branch lands.
