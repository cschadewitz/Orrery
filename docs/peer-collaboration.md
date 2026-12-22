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
| ACP without MCP over ACP, on Orrery's own machine | the `orrery mcp --toolset peers` stdio shim (#1855), only on the owner's opt-in (below); otherwise checkpoint delivery only |
| Claude Agent SDK | the in-process `orrery` server |
| Codex app-server | the `orrery` dynamic tool namespace |

### The stdio shim's credential boundary

An ACP agent that does not offer MCP over ACP can still get the peer tools: Orrery hands it a stdio
MCP server, `orrery mcp --toolset peers`, in `session/new`, and the agent starts it. The shim
reaches the daemon with a **session token**. Because the agent starts the shim, the agent can read
that token, and so can every other process running as the same OS account. This section states
exactly what that token is and what it lets a reader do. The boundary suits an experimental
fallback on a trusted, single-user host; it is not isolation between projects or processes that
share an OS account. The shim is off unless the owner turns it on (see "Turn the shim on" below),
and MCP over ACP stays the preferred route.

**What the token is.** A random 256-bit secret, `orsess1.<token id>.<secret>`, issued by the
daemon for one participant. It is not a principal credential: it carries no permission, no
`runs.*` access and no identity of its own. The daemon keeps only its SHA-256 digest, in memory.

**Where it lives.**

| Place | Holds the token? |
| --- | --- |
| The `session/new` message Orrery sends the agent (the shim's `env`) | Yes. This is how it reaches the agent. |
| The shim process's environment (`ORRERY_SESSION_TOKEN`) | Yes, from its start. The shim reads it once and deletes it from its own environment, so nothing the shim starts inherits it. The OS still shows the shim's initial environment to the same OS account, and to privileged users (`/proc/<pid>/environ`). |
| The agent process's memory | Yes. Whatever the agent does with the `session/new` it received (its own logs, transcripts, child processes) is outside Orrery's control. |
| Any command line (`argv`), so any process listing | No. The shim's arguments are `mcp --toolset peers`. |
| Orrery's logs, run events, error texts and stderr tails | No. Every value in the shim's environment is redacted from what Orrery records. |
| The audit log | No. Records name the token id, never the secret. |
| The workspace, the store or any other file Orrery writes | No. |

**Who can read it.** The agent process, anything that process runs, and any other process running
as the same OS account, whether or not the agent started it (through `/proc`, or a debugger). This
is the same boundary as the agent's own tools: Orrery does not separate processes of one account.
Another unprivileged OS user cannot read it. A privileged one can: root, an administrator, or any
account the OS lets read or debug other users' processes.

**What it can do.** Only the peer toolset of the one participant it was issued for: list that
participant's tools (`session.tools.list`) and call them (`peers.tool.call`). The participant
comes from the token, never from a call's arguments, so a token cannot act as another
participant. Each call runs the same handlers as the relay route and is held to the same checks:
the run owner's live `peers.use`, the node's grant (`collaboration.can`), the participant's
current generation, the step's live turn and the node's limits. Before its session opens, a token
can only list tools.

**Where it is taken.** Only on `POST /session-rpc`, from a loopback peer on the daemon's TCP
listener, with no `Origin` and no query string, in `Authorization: Bearer` only. Everywhere else
(`/rpc`, `/socket`, any other method, another toolset, a non-loopback peer, the tailnet ingress, a
proxy) it is refused with the same `401 AUTH_INVALID` as an unknown token. The shim itself only
connects to a loopback URL, and the shim is offered only to agents on Orrery's own machine (not to
SSH hosts).

**A trusted proxy on loopback turns the shim off (fail-closed).** `/session-rpc` refuses any request
whose socket peer is a trusted proxy (`trustedProxies`), because a proxy relays requests that did
not start on this machine. The check is on the socket address alone, and the shim connects from the
same loopback address it connects to: `127.0.0.1`, or `::1` for a daemon bound to `::1` or `::`. So
if `trustedProxies` names that address (a reverse proxy on this machine reaching the daemon over
loopback), every direct shim request from it is refused too, not only the ones the proxy relays: the
daemon cannot tell them apart, and it refuses rather than guess. On such a daemon the shim never
lists its tools, its token is revoked, and the session goes on as if the shim were off (checkpoint
delivery only, and a node that may `send` or `discover` on it is refused). This is a limitation of
that configuration, not a rule that leaves direct local use of the shim open. Orrery does not relax
the check to make it work; use an agent with MCP over ACP, or a proxy that reaches the daemon from
an address other than the one the shim uses.

**Its lifetime.**

| Event | What happens to the token |
| --- | --- |
| Shim launched, before the session opens | Issued *provisional*: it can list tools, nothing else. Never renewed. |
| The session opens | Bound to the generation that open registered. It works from now on. |
| No listing made with it within 5 seconds of `session/new` | Revoked: the shim is not served. |
| The open fails or is cancelled | Revoked. |
| The step puts its session back (the step ends, a retry follows, the run pauses) | Revoked, even if the participant stays registered for a retry or a later drive. |
| The participant's next generation (a retry, a replaced session) | Revoked. |
| The participant closes (step done or failed, run cancelled or ended) | Revoked. |
| The run owner's `peers.use` is revoked | The token stays, but every call is refused at the call, as on every other route. |
| Ten minutes without renewal | Expired. Orrery renews a bound token while its session holds it. |
| The daemon stops or restarts | Every token ends: they exist only in its memory. |

A revoked token also ends any call in flight on it (an `inbox_wait` stops), and that call's result
is withheld. Every durable write a call makes is checked again under the mailbox journal's lock.
Each token's issue, binding and end is in the audit log as a `session.token` record, by id and
reason (`docs/daemon-security.md`, "Audit"). The reason `subject-ended` means the token ended with
what it was issued for, not that the participant closed: the participant closing, the step putting
back the session the token was issued for (session release), or the open it was issued for
failing, being cancelled or seeing no listing in time. The other reasons are
`generation-advanced` (the participant's next generation), `expired` and `daemon-stopped`.

**What a leaked token adds.** Someone who reads the token can do what the agent can already do with
its own peer tool calls, for that one participant, while that one session lives. That means
listing peers, sending as that participant, and reading and acknowledging its inbox, all within the
node's grant and limits. They cannot do anything else: no other participant, no other run, no
daemon method, no operator read, no access after the session ends. A token taken from a session
that has ended is refused.

**Compared with MCP over ACP.** On the relay route, the peer tools are answered inside Orrery's
own process over the ACP connection, and no secret exists for the agent to see. The authority is
the same (the participant, its generation, the live turn, the owner's grant, the node's limits),
but only the agent's ACP connection can use it. The shim adds one thing: a bearer secret that any
same-user process holding it can present over loopback until the session ends. The listing the
session waits for shows that some process holding the token reached the daemon, not that the shim
made it. Orrery cannot prove which process uses the token.

**Turn the shim on.** Prefer an agent that offers MCP over ACP: on that route no token exists.
Turn the shim on only on a host where you trust every process of the account Orrery and the agent
run as. It is off by default, and needs both:

- the incubating `peer-collaboration` flag (`ORRERY_INCUBATING=peer-collaboration`), and
- the owner's explicit opt-in to the experimental `peer-stdio-shim` flag, in `orrery.config.yaml`:

  ```yaml
  experimental:
    peer-stdio-shim: true
  ```

  or `ORRERY_EXPERIMENTAL=peer-stdio-shim` in the daemon's environment.

`experimental:` is read when the daemon starts, so a change waits for a restart. The daemon logs
the flag's warning whenever a configuration with it on becomes active. Without the opt-in, such an
agent gets checkpoint delivery only, and a node that may `send` or `discover` on it is refused.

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

What an operator needs to know about where things live:

- **One mailbox per request, on the root run's daemon.** Every message in a run tree is stored
  by the daemon that drives the root run, in that run's journal, whatever machine the agents run
  on. Read and cancel there: `orrery peers ... --host` names that daemon.
- **Agents on an SSH host** (`hosts:` in `orrery.config.yaml`) use the same mailbox as local ones.
  Their tools reach the daemon through the SSH connection the step already uses. Nothing extra is
  exposed on the host, and the participant's capability token is never written to its workspace.
- **Agents in a run delegated to another daemon** join through the delegation bridge. They show
  as participants with `bridgedFrom` (the other daemon's workspace). A message a remote agent sent
  shows as `forwarding` until the root's daemon admits it. If the tunnel drops, deliveries to remote
  agents wait as `pending` and resume when it returns, and a delegating session that recovers the
  step from its delegation receipt picks the bridge up again from both journals. A remote daemon that refuses one (a limit it sets lower, a
  closed recipient) sends the sender a `status` message, from the recipient, saying it was not
  delivered and why; the message is not retried.

### How a delegated step joins

A step whose agent is `type: orrery-daemon` and whose node selects `collaboration` registers no
participant on the parent. Its delegating session asks the remote to admit the run with a
`collaboration` field naming the group, the parent's workspace and the parent's scope, then runs
the bridge on every poll of the delegated run, both ways, until the run ends; the remote agents'
mirrors then close.

- **The remote must take it.** The session delegates a collaborating step only to a remote whose
  `hello.admitFields` lists `collaboration` and whose `hello.methods` list the `peers.bridge.*`
  methods; to any other it is refused (`DELEGATION_REFUSED`, reason `protocol`) before anything
  is admitted. A remote lists the field only with peer collaboration on and its peer service
  running. The parent never infers it from the protocol version.
- **One group per delegated step.** A delegated node that names more than one group fails
  `PEER_UNSUPPORTED`.
- **The remote's own nodes join by their own selection.** The delegated workflow's agent nodes
  join the group named in their `collaboration`, under the remote's configuration; name the same
  group on both daemons. The remote's limits apply to what reaches its agents, and the parent's
  participants mirrored there count toward the group's `maxParticipants` on the remote: set it
  for the whole team, not only the remote's own steps.
- **The remote records it.** The field is kept on the remote run's `run.created` event, so a
  restarted remote still serves the bridge for that run, and only for it: its `peers.bridge.*`
  methods answer only the parent workspace the admission named, for a run admitted into that
  group, and answer any other caller as if the mirror did not exist.
- **A mirror closes before it can carry anything stale.** Each pass first closes the mirror of a
  participant that went away or whose grant changed, before it forwards anything, so nothing
  crosses under a grant its origin no longer holds; what was sent through it is settled without
  being delivered. A participant whose step ended still has what it sent before then forwarded in
  that pass, and its mirror closes after.
- **The credential needs `peers.use`.** Issue the parent's credential on the remote with
  `orrery auth issue ... --peers`.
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

## Hooks and the lifecycle bus

Peer messages are kept out of hooks. A peer inbox turn's prompt still passes the `prompt.pre` hook
gate ([hooks](hooks.md)), but the gate sees a placeholder that gives only how many messages the
prompt carries (`peerBlockPlaceholder`), never their bodies, senders or ids, and `payload: full`
does not change that. The hooks' lifecycle bus (`LifecycleBus`, `packages/engine/src/lifecycle/`)
reserves the `peer.` prefix (`peer.message.admitted`, `peer.message.delivered`) for peer events
published there later, with ids and counts only. Nothing is published on it yet.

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
| `undeliverable` (`revoked`) | The run owner lost `peers.use`. Each of its participants closes as `revoked` at its next peer operation (a tool call, or its step's next checkpoint), and what was waiting for it, or held by it unacknowledged, ends here. Its step goes on without peer messages. | Restore the permission for new runs; closed participants do not reopen. |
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
nine agent steps in one collaboration group of one run, and each step is a real agent process that
makes its own peer tool calls through the daemon:

- seven run Claude Code on the Claude Agent SDK route through Orrery's in-process `orrery` server:
  six on Orrery's machine and one on an SSH host (a loopback sshd, `hosts:`), whose tools reach the
  daemon through the SSH connection its session runs over;
- one runs Claude Code through an ACP adapter that offers no MCP over ACP
  (`@agentclientprotocol/claude-agent-acp` 0.107.3, pinned), so it gets the `orrery mcp --toolset
  peers` stdio shim, and only once the owner has opted in;
- one is a step delegated to a second `orrery serve` (`type: orrery-daemon`) over SSH, where Claude
  Code joins the same group and is mirrored on the parent through the delegation bridge.

The run is started by a second principal (a `client` credential issued with `--peers`), not the
daemon's local owner, so that its `peers.use` can be revoked mid-run. A scripted stand-in answers
for every model, so the run needs no account or key. In that run:

- the agent on the SSH host asks another a question and sends the same send again under the same
  key, so the second send is a replay; it later reads the answer with `inbox_wait`, `inbox_read` and
  `inbox_ack`, and reports;
- the second agent waits with `inbox_wait`, then reads, acknowledges and replies;
- a third agent never reads its inbox and gets the report at the checkpoint, in an inbox turn
  Orrery composes;
- an operator steers the replying agent with `peers.steer` while it waits inside its turn
  (`collaboration.steer: true`);
- a sender's third message is refused at the recipient's mailbox depth;
- a note expires;
- an operator cancels a message before it is read;
- an agent's Claude Code process is killed (SIGKILL) after its message was admitted: its step fails
  and its participant closes as `step-failed`, the message stays `pending`, and its recipient then
  reads and acknowledges it. The workflow puts that step in a loop whose iteration may fail, so the
  run goes on; Orrery does not retry an agent step that already sent a prompt;
- the link under the delegation tunnel's SSH connection is cut while the delegated agent waits, and
  a message is sent to it: it stays `pending` and nothing reaches the second daemon while the link
  is down; when the link is back the delegating session reconnects and the message crosses once,
  where the remote agent reads and acknowledges it;
- the daemon is stopped while one agent holds a claim and the ACP agent, checkpoint-only, holds its
  turn. It is started again over the same store, now with `ORRERY_EXPERIMENTAL=peer-stdio-shim`.
  After effect reviews and `runs.resume`, the first agent's next generation receives its message
  again as a possible redelivery, and the ACP agent's next generation opens with the shim and reads
  and acknowledges a message with tools;
- while the ACP agent holds a second message it has read and not acknowledged, the run owner's
  credential is revoked (`orrery auth revoke`): its acknowledgment is refused, it closes as
  `revoked`, the delivery becomes `undeliverable` (`revoked`), and its step still completes.

That covers all eleven required cases, so the run can reach `passed`, and the workflow fails on
anything else. It is one run on one Linux runner: the SSH host and the second daemon are on the
same machine, over loopback sshd, not separate machines.

Native evidence shows what Orrery and real agent programs do. It does not show how a real model
behaves: the stand-in follows a script and never decides whether or when to use a tool, so it
says nothing about whether a model reads, answers or ignores its peers. The routes it covers are the
Claude Agent SDK (local and SSH host) and ACP without MCP over ACP (through the shim); it covers no
Codex app-server agent and no ACP agent on the MCP relay.

| What | `synthetic` / `durable` | `native` |
| --- | --- | --- |
| The mailbox contract: send, replay, claim, receipt, acknowledgment, cancel, close, a new generation, expiry and the mailbox limit | Yes, against the service (in memory, or the JSONL journal) | Yes, through a real daemon, for replay, receipt, acknowledgment, cancel, close, a new generation, expiry and the mailbox limit |
| The daemon's reads and `peers.changed`, for an owner, a reader and a stranger | Yes, by `packages/daemon/test/peers-five-agents-1856.test.ts` | Reads as the daemon's owner only |
| Real agent processes calling `peers_list`, `peer_send`, `inbox_wait`, `inbox_read` and `inbox_ack` | No | Yes: Claude Code on the Claude Agent SDK route, and Claude Code through an ACP adapter without MCP over ACP (through the shim). No Codex app-server agent, and no ACP agent on the MCP relay |
| A killed sender | `synthetic` / `durable`: the participant is closed | Yes: the agent's process is killed after its send was admitted; the message reaches its recipient |
| Checkpoint delivery in an inbox turn | No: the driver claims with `via: checkpoint` | Yes: the message reached the model in the prompt Orrery composed |
| Steering into a live turn | No: the driver changes the delivery path, not a real session | Yes: the `peers.steer` text reached Claude Code's model beside the result of its next tool call, in the same turn (Orrery's `PostToolUse` hook, after an MCP tool) |
| A daemon restart over the durable journal | `durable` only: the service is rebuilt from the file | Yes: `orrery serve` stopped and started over the same store; recovery and resume by an operator |
| The stdio shim (`orrery mcp --toolset peers`) | No: only the participant's registration changes | Yes: a checkpoint-only ACP agent's next generation, after the owner's opt-in and a restart, reads and acknowledges through the shim |
| Revoking `peers.use` mid-delivery | `synthetic` / `durable`: the participant is closed as revoked | Yes: the run owner's credential is revoked while an agent holds a message; the delivery becomes `undeliverable` (`revoked`) |
| The SSH tunnel to a host agent | No: the SSH worker is registered like a local agent | Yes: Claude Code on a loopback SSH host makes all five tool calls through its session's SSH connection |
| The delegation bridge to a second daemon, and a dropped tunnel | `durable` only, between two services; end to end by the two-daemon bridge test below | Yes: a step delegated to a second `orrery serve` over SSH, with the link under its SSH connection cut and restored |
| A real model's behaviour | No | No: a scripted stand-in plays the model |

The delegation bridge itself is exercised end to end by
`packages/cli/test/peers-bridge-two-daemons-376.test.ts`, in the main check and in the **Two
daemons** workflow: a parent orchestrator delegates a collaborating step to a real `orrery serve`
with `runs.admit`, and its delegating session bridges the mailbox from its poll. A question crosses
to the remote agent and its answer comes back; a message over the remote's body limit comes back to
the sender as a `status` message; the link is cut and restored mid-run and the session reattaches;
the delegating `DaemonSession` is recovered (a new session, with a new peer service over the same
journal and new receipts over the same files; not an orchestrator restart): it reattaches to the
same remote run from its receipt and forwards what was sent while it was down, once; and a remote
that does not list the admit field is refused before anything is admitted. It uses a scripted
agent on the remote and drives the parent's lead through its own peer tools; it is not a
five-agent run and records no evidence level.

The widened **Two daemons** workflow does not run the five-agent proofs; it runs the SSH host test
(`packages/cli/test/peers-ssh-host-2254.test.ts`, below). **Peers native** runs the native proof on
pull requests into `main` that touch peer code, and on demand, and passes only when the report says
`passed`. It keeps the evidence and the rendered report as an artifact and in the job summary. To
produce the reports:

```sh
ORRERY_PEER_EVIDENCE=/tmp/peer-evidence.json pnpm exec vitest run packages/testing/test/five-agents-1856.test.ts
node tools/peer-evidence-report.js /tmp/peer-evidence.json --out peer-evidence.md
# native: needs `pnpm run build`, Linux with sshd, a Claude Code binary (claude-sdk-acceptance.yml pins
# the version) and the ACP adapter's entry script (peers-native.yml pins the version)
ORRERY_PEER_EVIDENCE=/tmp/peer-native.json ORRERY_CLAUDE_SDK_CLAUDE=/path/to/claude \
  ORRERY_PEERS_ACP_AGENT=/path/to/claude-agent-acp/dist/index.js \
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
