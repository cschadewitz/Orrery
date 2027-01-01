# ADR 0014 — Coordinator agent: a daemon service that hosts a tool-only session behind an approval gate

**Status:** accepted (experimental behind the `coordinator` flag since #1908, tracked in #1875; remote use incubating behind `coordinator-remote` until #1902)

## Context
Orrery has no orchestrator agent. `Orchestrator` (`packages/engine/src/orchestrator.ts`) is the
deterministic run driver, the planner is an ordinary step agent, and outside agents drive Orrery
through the MCP operator server (`orrery mcp`) or the ACP facade (`orrery acp`). A person who is
not in an editor has no one to ask "what is running, why did it fail, start this again on those
three items".

Most of the parts exist separately: the operator tools and their bounds, the step session
factory, the guarded method table and its presets, live session controls, inputs, enrollment of
remote daemons, and a store journal added without a format change (the memory journal, ADR
0012). None of them is joined to a long-lived conversation with a person on the other end.

## Decision
- **One coordinator service per daemon**, so one per workspace. `CoordinatorService` is built with
  the daemon and reaches method handlers as `MethodContext.coordinator`, present only while the
  flag is on, as `MethodContext.memory` is. It keeps many threads and, by default, one live
  agent session. A thread belongs to the principal who opened it and is scoped to the daemon's
  workspace. The app talks to the coordinator on the daemon it is focused on. Not an app feature
  (the app imports only `@orrery/protocol` and `@orrery/design`, ADR 0008) and not a workflow run
  (a run that never ends does not fit the run model).
- **A thread is a journal.** One append-only log per thread, `<store>/coordinator/<threadId>.jsonl`,
  written through `JsonlLogDir` with a reducer in core, in the shape of the memory journal: a new
  directory an older Orrery never opens, so no store epoch change and no SQLite migration. The
  journal is the source of truth; an agent's own transcript is a cache. Tool arguments and
  results are kept as identifiers and digests, not bodies. A closed thread can be purged, and is
  after `coordinator.retentionDays`, unless an action in it is not settled or ran with an `unknown`
  outcome that is not reconciled: its journal is the evidence to reconcile it from (#1906). A long thread
  carries a summary the model wrote (`thread.summarized`, labelled as the model's, never a record);
  a fresh session is primed from it and the messages after it.
- **Hosting: an agent with no tools of its own, denied by capability.** `coordinator.agent` names an
  agent in `agents[]`, opened through the same `SessionFactory` the engine uses, so every existing
  guard, secret rule and host check applies. Naming an agent is not enough: the service starts a
  coordinator session only on a supported route (agent and transport) that can enforce the
  tool-only profile, in which every tool of the agent's own (commands, edits, reads, network,
  other MCP servers) is denied by the route's own capability, not by asking the agent, and only the
  coordinator's tools are allowed. The route must establish that restriction before the session
  starts, and the service refuses to start, with an error naming the route, when it cannot (an
  unknown agent, a transport with no tool-deny capability, a restriction the agent did not confirm).
  A configured permission, a prompt, or an empty scratch working directory under the store does not
  prove isolation and is never treated as the boundary; the scratch directory only keeps stray
  output out of the workspace. No judge, no secrets beyond the agent's own login. One reserved
  session slot outside `limits.maxAgentSessions`. Which route qualifies was left to the hosting
  spike (#1876); "The host route" below records what it came to.
- **Transport: a stable ACP agent with a stdio tool server first.** (Superseded: see "The host
  route" below.) The session's MCP servers name
  `orrery mcp --toolset coordinator`, holding a per-session capability token that may call only
  `coordinator.tools.list` and `coordinator.tools.call` for its own thread, lives in memory only
  and ends with the session. The stdio host and the token are one shared component, built by the
  peer-collaboration workstream (`orrery mcp --toolset <name>`). In-process transports (the Claude
  ACP relay, the Claude Agent SDK, Codex app-server) follow in a later phase; all of them call one
  gateway.
- **One tool registry.** The operator tool table moves to `packages/protocol/src/operator-tools.ts`
  with an effect class (read, message, mutate, run), an approval rule and an audience per tool.
  The MCP operator server and the coordinator read the same definitions; the coordinator adds its
  tools there rather than starting a second surface. Outside MCP clients get the shared tools
  under their own credential; mandates, watches and notifications stay coordinator-only.
- **The model never holds authority to act.** A read runs as the thread's owner, narrowed to the
  coordinator preset's read permissions. Any other call becomes a pending action in the journal
  and returns "waiting for approval". A person decides it with `coordinator.use` plus the
  permission the underlying method needs, and the daemon executes it as that person, with an
  optional `via` naming the thread and action on the event and the audit record. A denial is a
  tool result; an undecided action expires, never into a yes.

  **One exception: `memory_propose` (#1905).** A memory proposal does not become a pending action.
  It is an audited, private, pending write to this daemon's memory journal, never an accepted
  memory: it lands as the thread owner's own `proposed`, `inferred`, private entry, traceable to the
  thread and the tool call that made it, that no brief, search or other reader sees and that
  `memory.admission` never admits. Only the owner's own accept in the memory review
  (`memory.accept`, under their own credential) makes it a memory, so that accept is the person's
  decision and a second approval card would ask for the same decision twice. The write needs the
  owner's current `memory.write` and the `memory.marks` opt-in, both asked again under the memory
  journal's lock, and is bounded per turn. Fail closed: the tool is offered, and a call is written,
  only while `coordinator.approvals.mutate` is `ask`; under `mutate: deny`, the policy that
  disallows coordinator mutations, it is not offered and a call is refused, checked again under the
  lock. Widening this exception to any other write, or to `mutate: deny`, needs this ADR amended.
- **Durable, idempotent action journaling comes before any live effect.** No approved action
  reaches a method, on this daemon, a linked daemon or through the app relay, until the journal
  that records it is durable and idempotent. Its `action.*` events are written with a durable,
  keyed append (flushed to disk before the call starts, keyed by the action id so a retried
  append is never written twice), the call carries an idempotency key derived from the action
  id, and after a crash or restart an approved action with no `action.executed` is reconciled by
  that key or its receipt, never made a second time. A call whose outcome cannot be reconciled
  is recorded `unknown` and left for a person, never retried by itself. The first journal's
  plain append does not meet this, so until the action gate (#1885) adds that append the
  coordinator executes no action at all.
- **Bounded mandates.** One approved card may cover a named series: listed tools and target
  patterns, a maximum number of actions and an expiry, within `coordinator.mandates`. A mandate
  never covers publishing a workflow, answering an input, revising one, the first use of a linked
  daemon, or a daemon it does not name. Each use is still an action in the journal and the audit
  log. Mandates are visible in the thread and revocable at the next call.
- **It never answers a permission ask, enforced where the answer lands.** The coordinator lists
  inputs and can carry a person's own click on a decision or question card; it never offers
  "always", so shell is never auto-allowed by construction. The refusal is not left to the
  coordinator or to the caller's claim. In every case the input's kind is read from the receiving
  daemon's own input record when the answer is executed, never from the tool arguments. Because
  `inputs.answer` is one permission for every input kind, and a preset is expanded into the
  credential at issue, no preset alone can express the refusal. It sits at three points:
  - **Own daemon: the action gate.** A coordinator answer reaches `inputs.answer` as an approved
    action, executed as the approving person (whose credential holds `inputs.answer`), with `via`
    naming the thread and action. So the gate keys on the route, not the caller's credential: it
    refuses to create, and again to execute, an `answer` action whose target input is of kind
    `permission`.
  - **Linked daemon: a credential purpose.** A credential issued with the `coordinator` preset
    records the purpose `coordinator`, bound to its credential id at issue, and `inputs.answer`
    refuses a `permission`-kind input for any credential with that purpose. The preset, the purpose
    and this check arrive in the same protocol minor (2.89), so no daemon can issue a coordinator
    credential without enforcing the refusal; a daemon one release behind cannot issue one at all.
    A release that predates them must not read a stored coordinator credential as an ordinary one
    either, as it would after a downgrade of the linked daemon. So, following the precedent of
    `planPermissions` and `memoryPermissions` (ADR 0012), a coordinator-purpose record keeps every
    grant out of `permissions`, which stays empty: its grants sit in a separate key
    (`coordinatorPermissions`) beside `purpose` and the owner bound below, and are honoured only
    together with them. An older reader drops the keys it does not know, reads the rest of the
    file, and finds a credential that holds no permission at all, so it refuses every call through
    it, `inputs.answer` included. No coordinator grant is a permission name that an older reader
    rejects inside `permissions`, which would make it refuse the whole credentials file instead of
    one credential.
  - **App relay.** The relay's fixed allowlist excludes answers to `permission`-kind inputs,
    checked against the bundled daemon's own input record, and the bundled daemon also refuses a
    relayed call (one carrying a coordinator `via`) that answers a `permission` input. The bundled
    daemon sees the app's local credential, so the purpose check above never fires there.

  An answer to any other input kind passes only with the person's exact, current approval of that
  answer: recorded for that input and that value, given after the input was raised, not expired,
  and never covered by a mandate. A turn nobody asked for (a watch firing) may only read and
  notify unless a mandate covers the call. The thread view shows the thread's watches (by run and
  condition, never by id) and its notifications (2.91); a person may cancel a watch there, and the
  agent has no tool that does what that cancel does.
- **Linked daemons.** A coordinator reaches other daemons only by dialling out over a link it was
  enrolled on, through the existing `remotes:` enrollment (`orrery remote enroll <id>
  --coordinator`): host key pinned first, then a credential issued by the remote over the pinned
  connection with a new `coordinator` preset (runs, artifacts, workflows, plans and agents;
  start, control, and answer non-permission inputs; never a permission answer, which the linked
  daemon refuses for this credential's purpose as above; no configuration, standing rules,
  secrets, memory or maintenance). It is a separate credential generation from the delegation one,
  so either is revoked alone. Approval is given and recorded on the coordinator's daemon; the
  linked daemon checks the coordinator principal like any credential. A link belongs to the
  principal who enrolled it: the remote issues its credential no broader than that person's own
  scope there, and only threads that person owns may use the link. A thread whose owner did not
  enroll a link gets no reads or actions through it (fail closed), so a link credential never
  widens what a thread can read, and the linked daemon enforces that bound itself because the
  credential carries it. The bound is live, not a snapshot taken at enrollment. The credential
  names its owner's principal on the linked daemon, and the linked daemon authorizes every call
  through it against the intersection of the link's own grant and scope with what the owner's
  live credentials there grant at the time of the call (unrevoked and unexpired, other
  coordinator-purpose credentials excluded), never a copy cached at issue. So when the owner's
  grant there narrows, the next call through the link is narrowed with it. When the owner has no
  live credential left there, or their principal is removed, the link credential is refused and
  the linked daemon revokes it; it stays revoked if the owner is granted access again, and the
  link must be enrolled again. A linked daemon one release behind offers fewer tools: the
  coordinator leaves out any tool whose method its `hello.methods` lacks. There is no workflow
  authoring on a linked daemon in this plan: a workflow reaches one through the existing copy
  step, so the preset reads and starts workflows but never edits or publishes them there.
- **App relay for the bundled daemon.** No daemon can dial the app's bundled daemon, so a remote
  coordinator reaches it only through the open app: per remote daemon, off by default, the
  app's main process forwards the methods behind coordinator tools, and an action passes only
  with an approval given in that app for that exact call. No credential leaves the computer and
  no listener is added.
- **Relations.** The ACP facade stays a separate front door for an editor; the two share engine
  and store, not a surface. The MCP operator is the same surface with different authority: an
  outside agent's writes run as its credential, the coordinator's wait for a recorded approval.
  Project memory stays the long-term memory: a thread gets the brief a step gets and may later
  search and propose (the exception above), never write a linked daemon's memory. The brief is
  sent only if, at dispatch, the owner's credential still holds `memory.read` and the brief's
  scope (place, private-entries rule, budget, person) is unchanged since it was composed;
  otherwise the prompt goes without it and the journal records `memory.withheld`. Judges, the planner and the engine's
  `Orchestrator` are untouched. In peer collaboration the coordinator joins a team as the
  principal's participant through the reserved `peers.participate` grant; live delivery to a
  running agent reuses that workstream's steer-or-checkpoint module rather than a second one.
- **Landing.** An incubating flag on `main`, `coordinator`, with fragments under
  `changelog.d/incubating/coordinator/`, in small pull requests. Nothing here breaks the store or
  the protocol: every wire change is a new method, notification or optional field, found by
  method name in `hello.methods`, and a daemon with the flag off lists none of it. Protocol
  minors 2.83 to 2.91 are reserved for it (2.91, watches on the thread view, landed after the
  dashboard's block). The flag moves to `experimental` for single-daemon use
  once approvals, authoring, runs and mandates land; linked daemons stay incubating until their
  acceptance matrix passes.

## The host route (amended 2026-12-25)
The transport order above put a stdio tool server for an ACP agent first. That is dropped, because
no ACP agent qualifies as the host, whatever carries the coordinator's tools:

- **Claude Agent SDK, in process: the one route that hosts.** Claude Code starts with no built-in
  tools, settings files, plugins or subagents, and says so when the session opens; a session that
  does not is closed. The coordinator's tools are served in the daemon's process, so the agent holds
  no credential. An opt-in run with a real model passed (#1896, recorded in docs/COORDINATOR.md), and
  it is experimental like the rest of the coordinator.
- **ACP agents, the Claude ACP relay among them: refused by design.** The agent runs its own tools in
  its own process. A permission policy sees only the calls it chooses to ask about, and nothing in
  the protocol lets the daemon take the tools away or have their absence confirmed. Serving the
  coordinator's tools to such a session, over ACP or a stdio server, does not change that.
- **Codex app-server: refused for now.** Its shell and patch tools are built in, and a sandbox narrows
  them without removing them. It qualifies when a Codex release can start with none and confirm it
  (#1904).
- **The stdio host and its token are not built for the coordinator.** They would serve only routes
  that do not qualify, and hand the agent's process a token the in-process route does without. The
  shared stdio host (`orrery mcp --toolset`, #1855) exists for peer sessions. The wire method
  `coordinator.tools.call` stays, and refuses every caller.

A route qualifies by the same test as before: it removes the agent's own tools itself, before the
session starts, and the session confirms it (`toolOnlyRefusal` in `packages/agents/src/tool-only.ts`).

## Acceptance requirements for later slices
The slices that build the runtime are accepted only with tests for these boundaries:
1. Hosting refuses to start a coordinator session on a route that cannot enforce the tool-only
   profile, and starts none when the restriction cannot be established; no test treats a
   permission setting or the scratch directory as proof of isolation.
2. A `permission`-kind answer is refused, with the kind read from the receiving daemon's own
   input record: by the action gate for an approved coordinator action, at creation and at
   execution; by `inputs.answer` for a credential whose purpose is `coordinator`; and by the app
   relay's allowlist and by the bundled daemon for a relayed call.
3. An answer to any other input kind passes only with the person's recorded, current approval of
   that exact answer.
4. A linked-daemon read returns nothing the thread owner could not read there at the time of
   the call: a link is usable only by threads whose owner enrolled it, and its credential is no
   broader than that owner's scope on the linked daemon. That holds after enrollment too: once
   the owner's grant on the linked daemon narrows, the next call through the link is narrowed to
   it, and once the owner's last live credential there is revoked or expires, the link credential
   is refused and revoked, and stays revoked when the owner is granted access again.
5. A credentials file holding a coordinator-purpose record, read by a release from before 2.89
   (its credential schema), loads the other credentials and grants that record no permission, so
   `inputs.answer` through it is refused for every input kind.
6. No approved action takes effect before its approval is durably journaled under a key derived
   from the action id: a crash between the approval and the call, or between the call and
   `action.executed`, leaves an action that is reconciled by that key or its receipt after a
   restart and is never executed twice.

## Consequences
+ The coordinator is composition: one new service, one journal, one permission (`coordinator.use`),
  one preset and one optional audit field, and no new engine path. Every call lands on a guarded
  method, so policy, claims, leases and admission stay in force.
+ Text injected into a run log or artifact cannot change anything by itself: every change is an
  action a person approves, or falls inside a mandate approved before the text was read.
+ Runs started through the coordinator are owned by the approver, so ownership checks keep working
  after the thread is gone.
− A fourth persistence shape beside run events, plan documents and memory: a thread's state is
  derived from its journal. Backups copy the whole store, so they hold it; the recovery inventory
  names it (#2429).
− One vendor's agent can host the coordinator today. Another needs a route that qualifies.
− Linked daemons are polled (`RemoteDaemonClient` has no push), so a watch on one lags and costs
  requests.
+ Watches keep their own cursor on the run-log feed. The lifecycle bus that hooks use (`LifecycleBus`,
  docs/hooks.md, #1932) is the shared seam for observing the same events; its `coordinator.` prefix
  is reserved for coordinator actions, published there later, and nothing is published on it yet.
− Approval fatigue is a real risk; cards stay short and specific, and mandates are bounded and
  expire.

## Amendment: one-off workflows (#2440)
Behind the incubating flag `one-off-workflows`, which also needs `coordinator`. The coordinator can write
a workflow graph for one task and run it after one approval, without a draft or a published workflow.

- **One card is the graph and its start.** The action holds the whole graph, its inputs and the daemon's
  own reading of them: agents, hosts, models, shell access, templates, published workflows and the turn
  limit. A graph the card cannot show whole is never put to a person.
- **Always asked.** No mandate covers it, and a turn a watch started cannot propose it.
- **What was shown is what runs.** The daemon reads everything again before the start and refuses if any
  of it differs. An approved action makes at most one run, owned by the approver.
- **Not a saved workflow.** The graph is recorded with its run and listed nowhere. Nothing else can start
  it. A person may turn it into an ordinary draft afterwards.
- **What a graph may hold** is a list of allowed steps and fields, so a new step type is refused until it
  is added: agent, decision, gate, variables, loop, parallel and published workflows. Command, plugin and
  code review steps, hooks, secrets, session forks and choosing a workflow at run time are left out.
- **Limits.** One turn limit, 30 unless set, is shared by the run and its child runs. At the limit the run
  pauses and asks. It counts turns, not money, and no spending cap covers every agent. Agents keep the
  permission rules they are configured with, and published workflows may hold what a one-off may not.
