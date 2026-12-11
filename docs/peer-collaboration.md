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

_Filled in by pull request A3 (#373)._ Illustrative until then: the configuration names the
groups and the limits; a workflow node joins a group:

```yaml
# orrery.config.yaml
collaboration:
  groups: { build-team: { maxParticipants: 8 } }
  limits: { ttlMs: 3600000, maxBodyBytes: 16384, mailboxDepth: 64 }
# workflow
nodes:
  api:
    type: agent
    collaboration: { group: build-team, can: [discover, send, receive], inboxTurns: 1, steer: false }
```

The run owner's credential needs the `peers.use` permission.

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
| ACP without MCP over ACP | the `orrery peers-mcp` stdio shim (#1855) |
| Claude Agent SDK | the in-process `orrery` server |
| Codex app-server | the `orrery` dynamic tool namespace |

## Steering

_Filled in by pull request B7 (#1854)._ A message marked `steer` reaches a running turn only where
the recipient node set `collaboration.steer: true` and its session has a native steer; otherwise it
is delivered at the next checkpoint.

## Delegated and remote agents

_Filled in by pull request B6 (#376) and C6 (#377)._ Agents on SSH hosts, and agents in a run
delegated to another daemon through the bridge.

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

## Recovery

_Filled in by pull request C6 (#377), with the evidence from #1856._

## For contributors: the contract

| What | Where |
| --- | --- |
| Ids, scope, participant, envelope, delivery states, limits, error codes, journal events, the reducer's signature, the capability token, tool arguments, `PeerService` | `packages/core/src/peers/` |
| Address and digest derivation (`node:crypto`) | `packages/core/src/peers/address.ts` |
| `PeerToolHandlers`, tool descriptions, fixed refusal texts, the delivered-message notice | `packages/agents/src/peer-tools.ts` |
| Wire views, method params and results, `peers.changed` (reads registered at 2.100) | `packages/protocol/src/peers.ts` |
| The operator read model over `PeerService` | `packages/daemon/src/peers-model.ts` |
| `orrery peers` | `packages/cli/src/commands/peers.ts` |
| The app's Messages tab, step strip, their model and hooks | `packages/app/renderer/src/peers/` |
| Delivery and presence words and glyphs, `peer` and `message` id kinds | `packages/design/semantics.json` |
| An in-memory `PeerService` for tests | `FakePeerService` in `packages/testing/src/peers/` |

Protocol minors for this work are reserved on the branch as 2.100 to 2.105 and renumbered above
`main` when the branch lands.
