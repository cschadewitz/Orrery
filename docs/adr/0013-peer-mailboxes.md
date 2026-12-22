# ADR 0013 — Peer mailboxes: participants, a per-scope journal and one service

**Status:** accepted (experimental behind the `peer-collaboration` flag on `main`, #1853; it landed from `feature/peer-collaboration` as incubating and was promoted)

## Context
Agents working at the same time inside one request (parallel branches, the items a program
dispatches, a step delegated to another daemon) cannot talk to each other today. A person relays
what one agent learned to another, or nobody does. The pieces a mailbox needs already exist:
principals and resource authorization (#328), pinned configuration generations (#332), store
contracts and conformance (#338), a stable id per delegated step (`TurnContext.delegationId`,
#883), Orrery's own tools inside agent sessions on three routes (the ACP MCP relay, the Claude
Agent SDK's in-process server, Codex app-server dynamic tools), validated append-only journals
(`appendDurableUnique`, ADR 0012), next-prompt delivery counted once (#356) and in-turn steering
on Codex app-server (#1174). There is no peer, mailbox or participant code.

Three constraints shape the design. Agents hold no daemon credential and are never principals
(`docs/daemon-security.md`). An ACP session takes one prompt at a time, and nothing may fake
injection by cancelling a turn. No model may be needed for any delivery decision.

## Decision
- **Scope.** A collaboration scope is one root run and every run under it (kind `run`), matching
  the rule that a run's access is its root run's. Its id is opaque (`psc_…`, derived from the root
  run), and it has exactly one home: the daemon that owns the root run. The kind `workspace` is
  reserved: it parses, and the reducer refuses it.
- **Groups.** Inside a scope, a participant finds only members of groups it shares. The
  configuration names the groups and their ceilings; a workflow node selects one with
  `collaboration: { group, can: [discover, send, receive], inboxTurns, steer }`. Sharing a
  workspace, a parent or an agent grants nothing.
- **Participant.** One per step visit that joins a group. Its address (`ppt_…`) is derived from
  the scope and the delegation id, so it survives retries and replaced sessions; a generation
  counter, starting at 1, tells the current attempt from a stale one. Binding kind `step`; kind
  `principal` (a daemon-level coordinator, or a person sending from the app) is reserved in the
  schema and refused by the reducer. Presence is computed on read, never stored. A closed
  participant never reopens.
- **Authorization, at every operation, never cached.** (1) The run's pinned workflow grant
  (#332). (2) The run owner's live `peers.use` permission, stored in its own credentials field so
  an older release still reads the file; `peers.participate` is reserved for principal
  participants. (3) The engine's binding of every tool call to the calling session's step and
  generation; the agent never names a sender. Operators read with `runs.read` on the root run and
  cancel with `runs.control`. Hidden equals missing for every id, count and notification.
- **Mailbox journal.** A ninth store seam, `MailboxJournal`: one append-only log per scope on the
  file and SQLite backends, holding participants and messages together so one lock orders
  registration, admission, quotas and fencing. Every append is checked by a pure reducer
  (`packages/core/src/peers/`) against the state it follows and written with
  `appendDurableUnique`; a stored journal always replays. No table, no migration, no store format
  epoch. A store without the `mailbox.durable` capability is refused in production.
- **Envelope and lifecycle.** A message (`msg_…`) is admitted durably before the sender is
  answered. Each recipient has a delivery with one of eight states (`pending`, `claimed`,
  `received`, `acknowledged`, `expired`, `cancelled`, `undeliverable`, `failed`); `received` is
  receipt, never understanding. Idempotency keys (derived per tool call when the agent gives
  none), per-recipient order, claims fenced by generation and claim id, at-least-once delivery
  with one documented duplicate window, and named limits on everything (limits.ts).
- **Delivery.** Five tools (`peers_list`, `peer_send`, `inbox_read`, `inbox_wait`, `inbox_ack`)
  behind one transport-neutral `PeerToolHandlers`, adapted by each route, plus `orrery peers-mcp`,
  a stdio MCP shim for ACP agents without MCP over ACP (#1855). Checkpoint delivery on every
  route: a framed block before each prompt, and a bounded number of inbox turns. A message marked
  `steer` reaches a running turn only where the recipient node opted in and the session has a
  native steer; otherwise it falls back to checkpoint delivery (#1854). Never a second prompt.
- **The shim's token** is a participant capability, not a principal credential: bound to one
  participant and generation, scoped to the peer tool call alone, short-lived, revoked at step
  end or generation advance, and never written to the workspace.
- **One service.** The tools, checkpoint delivery, the delegation bridge and the daemon's operator
  methods call the same `PeerService` functions, so their rules cannot drift, and principal
  participants later need a method table and guard change, not a second service.
- **Peer content is untrusted.** Delivered text is framed with its verified sender under a fixed
  notice. A message cannot grant a tool, answer a gate, add a recipient or change policy.

## Consequences
- Agents in one request coordinate without a person relaying, under bounds that stop two agents
  answering each other forever (rate, lifetime count, inbox turns, steer count).
- Message bodies stay in the scope's journal, and in store backups, until a pruning command exists.
- Each route has its own tool-call deadline; the longest `inbox_wait` must sit under all of them.
- Peer activity is a future source for the hooks' lifecycle bus (`LifecycleBus`, docs/hooks.md,
  #1932): the `peer.` prefix (`peer.message.admitted`, `peer.message.delivered`) is reserved for
  it, and its payloads will carry ids and counts, never a message body. Nothing is published there
  yet. A peer inbox turn already passes the `prompt.pre` gate, which sees a placeholder with the
  number of peer messages in place of their text.
- The work lands on a feature branch (`feature/peer-collaboration`) because it takes several
  protocol minors; they are reserved on the branch and renumbered at landing. The flag stays
  incubating after landing until a promotion pull request.

## Alternatives considered
- **A SQLite table.** Rejected for the MVP: needs a migration and a store format epoch, and does
  not serve the default file backend. The journal seam serves both.
- **A token handed to every agent.** Rejected: agents would hold daemon-reachable credentials. Only
  the shim holds one, and only a participant capability for five tools.
- **Delivering mid-turn by cancelling and re-prompting.** Rejected: it loses work and fakes
  injection. Steering uses only a session's native steer.
- **Cross-run or workspace scopes now.** Deferred to the coordinator effort; the scope kind is
  reserved so it needs no format change.
