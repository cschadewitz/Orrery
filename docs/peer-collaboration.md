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
    open, or a shim that was not confirmed served. A revoked token also ends any call still
    in flight, with nothing disclosed.
  - It expires ten minutes after its last renewal.
  - A daemon restart ends every token.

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

## Delegated and remote agents

_Filled in by pull request B6 (#376) and C6 (#377)._ Agents on SSH hosts, and agents in a run
delegated to another daemon through the bridge.

## Inspect and cancel

_Filled in by pull requests C1 to C4 (#377)._ `orrery peers` and the Messages tab on Runs.

## Recovery

_Filled in by pull request C6 (#377), with the evidence from #1856._

## For contributors: the contract

| What | Where |
| --- | --- |
| Ids, scope, participant, envelope, delivery states, limits, error codes, journal events, the reducer's signature, the capability token, tool arguments, `PeerService` | `packages/core/src/peers/` |
| Address and digest derivation (`node:crypto`) | `packages/core/src/peers/address.ts` |
| `PeerToolHandlers`, tool descriptions, fixed refusal texts, the delivered-message notice | `packages/agents/src/peer-tools.ts` |
| Wire views, method params and results, `peers.changed` (not registered yet) | `packages/protocol/src/peers.ts` |
| An in-memory `PeerService` for tests | `FakePeerService` in `packages/testing/src/peers/` |

Protocol minors for this work are reserved on the branch as 2.100 to 2.105 and renumbered above
`main` when the branch lands.
