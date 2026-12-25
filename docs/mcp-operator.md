# Orrery MCP operator interface (#327)

The daemon mounts the authenticated MCP reads and ten mutation/receipt aliases (since
`94a02bd`, 4 October 2026). `orrery mcp` provides stdio; `createOperatorHttpHandler` provides
the authenticated Streamable HTTP reference handler. The compiled production matrix runs with
required mounts in CI on Node 24 (`ORRERY_MCP_REQUIRE_PRODUCTION=1`).
See the [evidence map](archive/runtime-operator-integration.md#current-main-evidence-map)
and [production matrix](mcp-operator-production-acceptance.md). The earlier A/B/C
handoff and unapplied patch descriptions are historical design evidence, not
instructions for integrating the code. The work was tracked in
[#327](https://github.com/cschadewitz/Orrery/issues/327).

### Trusted projection mount

The read model accepts three internal `OperatorReadOptions` hooks; current daemon
composition supplies them together:

- `boundaryRow(params, row)` returns only the original authorized row plus allowlisted boundary
  fields. It closes over the authenticated invocation and existing production read services.
- `declaredRevisionActionId(params, row)` independently reads the exact pinned declaration.
  Never derive this from `boundaryRow` output or an unpinned active workflow. `undefined` means
  confirmed absence; unverifiable declaration evidence must refuse, rather than invent an action.
- `boundaryRevision(params)` supplies a stable opaque publication revision covering boundary
  identity/state, declaration, protected evidence and uncertainty. It must change on relevant
  publications even without a public event append, remain stable across per-call model instances,
  and detect rewind/replacement. This is an invalidation reader, not another journal.

An embedder mount lacking either trusted reader fails with `CONFIG_INVALID`. The model calls the hooks
only for authorized exact-run `runs`/`inputs` pages and validates `OperatorBoundaryProjectionSchema`
against the independently read action ID. Contradictions, changed identity/base fields, undeclared
actions and unexpected callback fields fail with `PROTOCOL_MESSAGE` without echoing their content.
A weak input viewer can receive the restriction-only action ID; stronger revision state/view
requires `runs.read`, `inputs.answer` and `runs.control`, plus current resource/workflow checks.
The composition preserves `unavailable` for uncertain protected evidence and propagates unexpected failures.
A bare empty observational array is not proof of `unsupported`.

Boundary revisions participate in signed page cursors. Emitted projections are reread before
publication; boundary/source changes return an empty `restartRequired` page, and current principal
checks run after awaited final checks. Enrichment is bounded before page sizing: the existing
12 KiB row summary, 100-row maximum, 64 KiB command and 256 KiB serialized MCP limits remain.
Plain source rows cannot independently publish a continuation guard. Pending replacement/history
and protected pending revision text remain unsupported by these tools.

The schemas can carry a 64 KiB revision payload, but the complete serialized MCP command still
has a 64 KiB transport ceiling, including its envelope and JSON escaping.

## Host-resource read (#491)

The injected-source draft adds `get_daemon_resources` → `operator.hostResources` with
only the discovered `target` parameter. It returns #495's shared v1 host snapshot.
It needs the separate `host.telemetry.read` permission, which the `owner` and `client` presets include.
`orrery serve` with token authentication mounts the operation and its collector (#490). Caller-visible workstream summaries additionally require `runs.read` and a
bounded authorized source; aggregate counts from a host snapshot are discarded.
See [the access policy](host-resource-access-policy.md) for the bounds, exact
fixture pin, ownership split and remaining production/actual-agent integration gaps.

## Local setup on current main

Use Node 24 or newer, build Orrery, and use an **already approved, explicit Orrery credential**:

```sh
# Inject ORRERY_MCP_TOKEN through the client's secret/environment mechanism.
# Do not put it in arguments, URLs, ordinary preferences or committed MCP JSON.
ORRERY_DAEMON_URL=http://127.0.0.1:6722 orrery mcp
```

Equivalent client command: `orrery mcp --endpoint http://127.0.0.1:6722 --token-env ORRERY_MCP_TOKEN`.
The helper does not start a daemon, discover an owner token, or accept unauthenticated
loopback compatibility. Stdout contains MCP frames only. Missing credentials or an older
daemon without `operator.discover` fails closed. Closing the adapter never cancels work.

The daemon's existing authenticated `orrery serve` setup is described in
[daemon security](daemon-security.md). Production composition enables operator read methods
only with a persistent workspace identity and token authentication. `--read-only` remains
read-only. Artifact content uses the existing protected read service, not filesystem access.

## Authenticated remote reference setup

`createOperatorHttpHandler({ daemonEndpoint, origin, allowedOrigins? })` returns a Fetch
handler mounted at **`https://<approved-host>/mcp`**. Its caller must supply an actual TLS
listener or the separately approved private bridge. The handler opens no network listener.
Use a fixed HTTPS origin; reject requests from any other origin/path, URL query credentials,
and browser Origins not explicitly allowed. A reverse proxy must construct the trusted
external Request URL itself, not trust a caller-supplied forwarding header. Do not publish
`/rpc` or forward arbitrary incoming daemon destinations.

The supported reference authentication is **the caller's Orrery bearer credential** in the
Authorization header. It is forwarded only to the configured private daemon; the daemon
verifies it and derives principal/audit attribution on every request. There is no shared
privileged backend token, owner fallback, client-supplied actor, or invented OAuth issuer.
The HTTP handler authenticates with `operator.discover` before parsing the MCP body. Servers
are created per HTTP request so MCP session identifiers cannot retain another caller's
identity. Remote HTTP errors do not include credential or backend diagnostic text.

The reference client uses `StreamableHTTPClientTransport` from
`@modelcontextprotocol/client` 2.4.0 with `requestInit.headers.Authorization`. The server SDK
is pinned to 2.6.0; this follows the [official SDK serving API](https://ts.sdk.modelcontextprotocol.io/v2/).
The server and HTTP handler are constructed afresh for each request, because the SDK (since
2.3.0) refuses to reconnect an active server or reuse a stateless transport. Repeated requests
and concurrent clients retain their own bearer-bound backend; no shared session holds authority.
The tests exercise the SDK's real Fetch handler, reference HTTP client, stdio framing, and
a real token-authenticated loopback daemon. They do **not** demonstrate TLS termination,
Tailscale reachability, OAuth compatibility, a private tunnel or actual-Cal tool availability.
A client that cannot present this credential mode needs a separately reviewed identity bridge.

## Tools, schemas and shared services

Tool definitions live in `@orrery/protocol`, in
[`operator-tools.ts`](../packages/protocol/src/operator-tools.ts), so the daemon can publish the
same tools without depending on `@orrery/integrations`. `OPERATOR_OPERATIONS` there holds each
operation's daemon method, executable strict input schema and allowlisted output schema
(`MCP_OPERATIONS` in `contracts.ts` is the same table). `OPERATOR_TOOLS` holds each tool's
name, description, operation and three more fields: `effect` (`read`, `message`, `mutate` or
`run`), `approval` and `audience`. `approval` records whether a person is asked before a
coordinator calls the tool: `auto` (never asked; every read), `ask` (asked unless a mandate
covers it) or `ask-always` (asked on every call; no mandate covers it). Answering an input
(`respond_to_approval`, and `continue_run`, which can carry an answer) and revising one
(`revise_input`) are `ask-always`, and so is `publish_workflow_draft`; the other writes are `ask`.
Only the coordinator's action gate acts on `approval` ([COORDINATOR.md](COORDINATOR.md#the-action-gate));
this adapter does not, because an outside client's writes run as its own credential.
`audience` is `all`, `coordinator` or `agent-peer` (reserved). The adapter lists and calls only
`all` tools; the table under [Coordinator tools](#coordinator-tools) says which tools are which. Dispatch, authority checks and result bounds stay in
[`server.ts`](../packages/integrations/src/mcp/server.ts).

MCP `tools/list` publishes those JSON schemas, descriptions and read/write annotations. The
annotations derive from `effect`: only a `read` tool is read-only, idempotent and
non-destructive. `mcp-operator-tools-list.test.ts` pins the published list for the owner,
operator, viewer and client presets. Tools appear only when the current verified backend
advertises their exact operation, and page tools additionally require their collection to be
implemented. The low-level SDK call handler checks authority before argument validation.
Discovery is repeated at invocation and after results, so cached tool availability never
substitutes for authority.

All calls except discovery and the agent-designed UI tools below require
`target: {workspaceId, instanceId}` copied from discovery.
There are no generic RPC, config-edit, shell, file-read, credential, grant or lease-break tools.

| MCP tool                                     | Private daemon operation / shared service                               | Parameters beyond target                                                         |
| -------------------------------------------- | ----------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| `discover_orrery`                            | `operator.discover`                                                     | none (also no target)                                                            |
| `list_runs`                                  | `operator.page`, runs                                                   | optional runId/workflowId/requestId, cursor, limit                               |
| `list_steps`, `list_children`, `get_events`  | `operator.page`, steps/children/events                                  | runId, optional stepRunId, cursor, limit                                         |
| `list_approvals`, `list_artifacts`           | `operator.page`, inputs/artifacts                                       | runId, optional stepRunId, cursor, limit                                         |
| `list_workflows`, `get_workflow_graph`       | `operator.page`, workflows/graph                                        | workflowId/version, or runId for the pinned graph                                |
| `list_requests`, `list_work_items`           | `operator.page`, requests/items                                         | optional runId/requestId, cursor, limit                                          |
| `get_run_provenance`, `list_launch_choices`  | `operator.page`, provenance/choices                                     | runId for provenance; cursor, limit                                              |
| `list_daemons` ¹                             | `operator.discover`, projected by the adapter (`linkedDaemonsOf`)       | none (also no target)                                                            |
| `list_agents` ¹                              | `operator.page`, agents                                                 | cursor, limit                                                                    |
| `get_plan` ¹                                 | `operator.page`, plans, or planItems with planId                        | optional planId (id or key), cursor, limit                                       |
| `get_schedule` ¹                             | `operator.page`, schedule                                               | planId, optional itemId (id or slug), cursor, limit                              |
| `get_workflow_draft` ¹                       | `workflowDrafts.get` (target checked, then left out)                    | workflowId                                                                       |
| `get_dry_run_report` ¹                       | `runs.dryRunReport` (target checked, then left out)                     | runId                                                                            |
| `get_agent_session` ²                        | `operator.liveSession` → guarded `runs.liveSession`                     | runId, stepRunId                                                                 |
| `message_agent` ²                            | `operator.controlSession` → guarded `runs.controlSession`, as a `steer` | runId, stepRunId, text (16 KiB at most), optional sessionId                      |
| `set_session_control` ²                      | `operator.controlSession` → guarded `runs.controlSession`               | runId, stepRunId, control (`model`, `effort` or `stop-task`), optional sessionId |
| `get_configuration_status`                   | `operator.config`                                                       | none                                                                             |
| `preflight_launch`                           | `operator.preflight`, #330 validator + #332 capture                     | purpose (`request`/`workflow`), optional workflowId/version, vars                |
| `get_artifact`                               | `operator.artifact`, existing protected artifact read                   | exact runId + artifactId, maxBytes                                               |
| `submit_request`                             | `operator.submitRequest` → #331 `submit`                                | guarded SubmissionCommand, retry                                                 |
| `start_workflow`                             | `operator.admitRun` → #331 `admitRun`                                   | guarded DirectAdmissionCommand, retry                                            |
| `get_admission`, `reconcile_admission`       | `operator.admission/reconcileAdmission` → sealed #331 operation         | operationId                                                                      |
| `cancel_run`                                 | `operator.cancel` → shared run control                                  | runId, optional reason                                                           |
| `respond_to_approval`                        | `operator.answer` → exact shared input control                          | discriminated decision (below)                                                   |
| `continue_run`                               | `operator.continueRun` → parent ContinuationService.admit               | production ContinuationCommand, retry                                            |
| `get_continuation`, `reconcile_continuation` | `operator.continuation/reconcileContinuation`                           | continuationId                                                                   |
| `revise_input`                               | `operator.revise` → #356 RevisionInputService.submit                    | production RevisionCommand, retry                                                |
| `get_ui_catalog`, `validate_ui_view` | `ui.catalog`, `ui.views.validate` | none; spec |
| `list_ui_views`, `get_ui_view` | `ui.views.list`, `ui.views.get` | optional status/pinned/threadId; viewId, optional revision |
| `propose_ui_view` | `ui.views.save`, on a proposer's credential only | spec, optional viewId + expectedRevision, note, addresses |

### Agent-designed UI tools (#1973)

What a view is, the catalogs a spec is written against and the limits are in
[AGENT-UI.md](AGENT-UI.md). This section is the tools.

| Tool | Calls | Needs | Answers |
| --- | --- | --- | --- |
| `get_ui_catalog` | `ui.catalog` | `ui.read` | The component kinds and data sources as JSON Schema, the limits, the accepted spec version and one worked example. Reads no user data. |
| `validate_ui_view` | `ui.views.validate` | `ui.read` | The spec as read with any warnings, or the issues to fix, each with a path and a code. Stores nothing. |
| `list_ui_views` | `ui.views.list` | `ui.read` | The caller's own views: id, title, whether it is a draft, the current and the latest revision, and how many comments are open. |
| `get_ui_view` | `ui.views.get` | `ui.read` | One revision's spec with the view's history. Never the data a view shows. |
| `propose_ui_view` | `ui.views.save` | `ui.propose`, and no `ui.manage` | The view after the save, the revision written and the validator's advice. |
| `get_ui_feedback` | `ui.feedback.list` | `ui.read` | The comments on one of the caller's own views: where each is, which revision, its text, and whether it is still open. |

The daemon's own coordinator is offered the same tools through its gateway when the
`coordinator` flag is on too (#1974). There, `propose_ui_view` is an action: the first proposal
of a view in a thread asks the person on a card, and that approval covers later revisions of the
view from the thread. See [Agent-designed views](AGENT-UI.md#asking-the-coordinator-for-a-view).

The six rows exist only on a daemon with the experimental `agent-ui` flag on (protocol
2.144, [ADR 0016](adr/0016-agent-designed-ui.md)); with the flag off discovery lists none of
their methods and `tools/list` is what it was. They call the `ui.*` methods themselves, as the
caller: a view belongs to the principal whose credential saved it, so the tools take no
`target` and reach only the caller's own views. The reads need `ui.read` and the proposal
`ui.propose`, which is absent on a `--read-only` daemon.

- **Give the agent a proposer's credential.** Issue one for the person's own principal with
  `ui.read` and `ui.propose` and nothing else of the view grants, beside whatever operator
  reads the agent should have:
  `orrery auth issue <principal> --permission ui.read --permission ui.propose`. The daemon's
  guard then refuses that credential every `ui.manage` method (activate, pin, unpin, rename,
  delete, writing and resolving a comment) and `ui.data.query`, whatever program holds it and
  whether or not a tool for the method exists. The tool list is a convenience; the credential
  is the boundary.
- **A proposal is not a decision.** `propose_ui_view` saves a draft, or a revision that waits
  as the view's latest. It never changes the revision a person sees. The daemon records it as
  agent-authored because the credential it verified may propose and not manage, with that
  credential's id and the route `credential`. This adapter adds nothing to the call: no
  marker, route or thread of its own, and the tool's input schema has no such key.
- **Not offered on the person's own credential.** A save on a credential that holds
  `ui.manage` is the person's own, and the daemon records it so; nothing an adapter sends
  could be trusted to say otherwise. So `propose_ui_view` is published only when discovery
  lists `ui.views.save` and none of the `ui.manage` methods (`uiProposalOffered`), and a call
  to it on any other credential answers `NOT_SUPPORTED`. The four reads are published either
  way.
- **No thread.** A proposal through this adapter belongs to no coordinator thread. Only the
  daemon's own coordinator gateway binds one, from its session, and no argument names one.
- **What is deliberately absent.** No tool keeps, activates, pins, unpins, renames or deletes a
  view, writes or resolves a comment, or reads the data a view shows
  (`UI_METHODS_WITHOUT_A_TOOL`, held by a test). Those are the person's own acts, and a
  view's data goes to the person looking at it, never back to a model.
- **Without an agent.** `orrery ui` calls the same methods from a terminal as the credential it
  presents: see [The `orrery ui` CLI](#the-orrery-ui-cli) below.
- **What comes back is untrusted data.** A spec, title or note read through these tools was
  written by an agent or a person, and the tool descriptions say so. The validator's text
  rules bound what a string can hold; they do not make it an instruction.
- **Bounds.** A spec is at most 64 KiB by the validator. The two tools that carry a spec,
  `validate_ui_view` and `propose_ui_view`, take a command of 72 KiB: the spec and 8 KiB beside
  it for the view id, the note, the comment ids and the envelope (`operatorCommandBytes`). So the
  largest spec a person can save can also be checked and proposed here, and a spec past the
  limit is answered with the validator's `too-large` issue instead of a transport refusal.
  Every other tool keeps the 64 KiB ceiling below. The Streamable HTTP entry point still holds
  a whole request body to 64 KiB and answers 413 past it, so over HTTP a spec and its envelope
  must fit in that; the room beside the spec is for stdio and in-process callers.

### The `orrery ui` CLI

`orrery ui` exercises views without an agent. Every command goes through the running daemon
over the same `ui.*` methods, as the credential the CLI presents. It is experimental: it needs
`experimental: { agent-ui: true }` in `orrery.config.yaml` (or `ORRERY_EXPERIMENTAL=agent-ui`) for the CLI and for the daemon, and it says
so when either is missing. `--host`/`--port` or `ORRERY_DAEMON_URL` choose the daemon.

| Command | Calls | Does |
| --- | --- | --- |
| `orrery ui catalog [--json]` | `ui.catalog` | Prints the spec version, the kinds and the sources with the permission each needs. `--json` is the whole catalog, with the props, params, fields, limits and a worked example. |
| `orrery ui validate <file>` | `ui.views.validate` | Checks a spec file. Advice is printed and does not fail it. |
| `orrery ui list [--status draft\|kept] [--pinned] [--json]` | `ui.views.list` | Lists the caller's own views. `orrery ui` alone does the same. |
| `orrery ui show <id> [--revision <n>] [--json]` | `ui.views.get` | Prints the view, its revisions with who saved each, and one revision's spec (the current one unless named). |
| `orrery ui save <file> [--view <id> --expected <n>] [--note <text>] [--json]` | `ui.views.validate`, then `ui.views.save` | Without `--view`, makes a new view, a draft. With `--view` and `--expected` (the view's latest revision as `show` printed it), adds a revision. |
| `orrery ui delete <id> [--yes]` | `ui.views.delete` | Deletes the view, then rewrites its local journal to drop its specs, notes and comments; if that rewrite fails the delete still succeeds (`purged: 0`) and the daemon retries at its next writable start. Backups and exported copies are not reached. It asks first; without a terminal it needs `--yes`. |

- **Whose a save is follows the credential.** With the person's own (one that holds
  `ui.manage`) it is recorded as theirs, and with a proposer's as an agent's. No flag says
  which.
- **A save never changes the revision a person sees.** After adding a revision the CLI says
  which revision is still shown. Choosing a revision, keeping, pinning, renaming and commenting
  are done in the app; the CLI has no command for them.
- **`validate` and `save` exit 1** when the spec does not validate, with one line an issue: its
  path, its code and what is wrong. `save` validates first, so nothing is written.
- **A spec file is read whole before the daemon sees it**, and one over four times the spec
  limit (256 KiB) is refused.
- **What is printed is inert.** A title, a note or a spec that somebody else may have written
  is printed as one line where a line is expected, and no control, bidirectional or invisible
  character reaches the terminal as itself.

¹ Protocol 2.84 (#1882), behind the `coordinator` flag (experimental since #1908). The adapter publishes these
tools, and `list_runs`'s optional `status` filter (display statuses), only while the flag is on
in its own process (`operatorToolsWith`); with it off, `tools/list` takes the same arguments as
before. The daemon pages the `agents`, `plans`, `planItems` and `schedule` collections, takes the
`status`, `planId` and `itemId` filters, and reads `list_approvals` without a `runId` (across every
run the caller can see: a client credential, its own runs) only while the flag is on in the
daemon; otherwise it refuses them as a 2.83 daemon does and discovery lists none of the
collections. A tool still appears only when discovery advertises its method and every collection
it reads to the credential: the agents collection needs `agents.read`, the plan collections
`plan.read`, `get_workflow_draft` `config.read`. A credential whose scope names its plans (#366)
reads the plan collections for those plans only, as the plan methods do: `plans` lists only
them, and any other plan, by id or key, is the not-found a missing plan gets. `list_daemons`
over MCP reports this daemon alone, id `here`. The coordinator's own `list_daemons` also lists its
linked daemons (#1898); the MCP tool is unchanged.

² Protocol 2.86 (#1887), behind the experimental `coordinator` flag and absent on `--read-only`,
like the run methods under them. `get_agent_session` is a read (`runs.read`): a running step's live
session, or `session: null` with `absent` naming why (the run `finished`, is `parked` at a gate or
wait, is driven by another process: `owner-unavailable`, or the step holds `no-live-session`) and,
for a parked run, what does work instead (`respond_to_approval`, `revise_input`, `continue_run`).
`message_agent` and `set_session_control` are `message` effects with approval `ask` (`runs.control`
and `runs.read`). `message_agent`'s `delivery` is only what the route answered: `steered` when the
agent confirmed its running turn took the words, `next-prompt` when they go first in the next
prompt, `unknown` when it did not say, or `not-deliverable` with the reason (also `not-supported`
and `session-changed`) when nothing was sent. `set_session_control` never takes `permission-mode`
or the MCP kinds: those stay with a person in the app. The run's log records each applied control
as `agent.session.controlled` with the caller as actor and `route: "operator"`, never the text.
`next-prompt` is a promise only the step can keep: a step may end before it sends another prompt.
Words the step's live delivery held (a route with no native steer, such as ACP) are followed in
the run's log (protocol 2.162): `guidance: "held"` on the steer, then, with the same actor, `sent`
once the prompt that carried them was answered, `unconfirmed` when that prompt was interrupted
after it may have reached the agent, or `dropped` when no prompt sent them before the step let go.
Through the coordinator, its agent is told at the start of a later turn which it was, and the same
notice is repeated until a turn carrying it is answered (#1888).
The guarded run methods run with the scope and permissions the call was bound with: a grant that
changed before dispatch (say, during the session read) is refused with a plain auth error and nothing
is sent; one that changed after dispatch withholds the result with the auth error and
`details: { dispatched: true, outcome: "unknown" }`, since the control may have taken effect.
`message_agent` marks `text` as `verbatim`, what an approval card shows exactly and the
coordinator's thread journal keeps. Through the coordinator the two writes are actions a person
approves (#1885); over MCP they run as the caller's credential.

The registry's workflow draft tools (`create_workflow_draft`, `open_workflow_draft`,
`edit_workflow_draft`, `review_workflow_draft`, `dry_run_workflow_draft`,
`discard_workflow_draft`, #1891) and `publish_workflow_draft` (#1892, `ask-always`) have the
`coordinator` audience: their approvals are the coordinator gateway's (docs/daemon-security.md), so
this adapter never publishes them.

### Coordinator tools

The coordinator ([COORDINATOR.md](COORDINATOR.md), experimental flag `coordinator`) reads the same
registry. Its gateway, not this adapter, decides each tool: reads run as the thread's owner, narrowed
to runs, artifacts, workflows, plans and agents (five reads add exactly one more of the owner's
grants, for that read alone; see [COORDINATOR.md](COORDINATOR.md#tools)); every other tool is an
action a person approves.
Mandates, watches and notifications stay coordinator-only. The `audience` column is the registry's;
the last column is whether an outside MCP client gets the tool, under its own credential.

| Tool | Effect | Approval (coordinator) | Audience | Over MCP |
| --- | --- | --- | --- | --- |
| `discover_orrery`, `list_runs`, `list_steps`, `list_children`, `get_events`, `list_approvals`, `list_artifacts`, `get_artifact`, `list_workflows`, `get_workflow_graph`, `list_requests`, `list_work_items`, `get_run_provenance`, `get_continuation` | read | auto | `all` | yes |
| `list_daemons`, `list_agents`, `get_plan`, `get_schedule`, `get_dry_run_report`, `get_agent_session` | read | auto | `all` | yes, with the flag on in the adapter's process (`list_daemons`: this daemon only) |
| `get_configuration_status`, `list_launch_choices` | read | auto, only while the owner holds `config.read`; run narrowed to the reads plus `config.read`, on this daemon only | `all` | yes |
| `preflight_launch`, `get_admission` | read | auto, only while the owner holds `runs.start`; run narrowed to the reads plus `runs.start`, on this daemon only | `all` | yes |
| `get_workflow_draft` | read | auto, only beside the draft tools and only for the draft an approval in the thread covers (`config.read`) | `all` | yes, with the flag on |
| `get_daemon_resources` | read | never offered: host telemetry (host identity, processor, memory, storage) is outside the coordinator's reads | `all` | yes |
| `message_agent`, `set_session_control` | message | ask | `all` | yes, with the flag on |
| `submit_request`, `start_workflow`, `reconcile_admission`, `reconcile_continuation` | run | ask | `all` | yes |
| `cancel_run` | mutate | ask | `all` | yes |
| `continue_run` | run | ask-always | `all` | yes |
| `respond_to_approval`, `revise_input` | mutate | ask-always; never a permission ask, never "always" | `all` | yes |
| `resume_run` | run | ask | `coordinator` | no |
| `create_workflow_draft`, `open_workflow_draft` | mutate | ask, once per draft | `coordinator` | no |
| `edit_workflow_draft`, `review_workflow_draft`, `dry_run_workflow_draft` | mutate | covered by the draft's approval | `coordinator` | no |
| `discard_workflow_draft` | mutate | ask | `coordinator` | no |
| `publish_workflow_draft` | mutate | ask-always | `coordinator` | no |
| `join_peer_collaboration`, `send_peer_message` | mutate, message | ask | `coordinator` | no |
| `read_peer_inbox`, `ack_peer_messages` | read | auto | `coordinator` | no |
| `request_mandate` | gateway's own | always a card | not in the registry | no |
| `watch_run`, `notify_user` | gateway's own | runs freely, within their limits | not in the registry | no |
| `memory_search`, `memory_propose` | gateway's own (project memory) | search runs freely; a proposal waits in the memory review | not in the registry | no |

`coordinator.tools.list` and `coordinator.tools.call` are daemon methods, not MCP tools: the
coordinator's session reaches its gateway in process, and `coordinator.tools.call` refuses every
caller until the shared stdio tool host's session token exists (#1855).

Current `orrery serve` registers the five read/preflight operations when their sources are
available and conditionally registers all ten mutation/receipt aliases when their production
services are installed. The compiled production matrix verifies all ten on the normal
authenticated daemon. Their shared service commands/receipts follow the production contract;
the adapter's outer `target` guard is not passed as a workflow variable. It is checked by the
server before mutation. Production registration uses the same schemas for HTTP and WS,
current verified invocation authority, existing resource checks and mutation/decision audit.
Tool presence still depends on an installed service, not a fixture callback.

For admission, `command` requires workflowId, workflowVersion, expectedWorkflowRevision and
expectedConfigGeneration from preflight. Direct launch does not manufacture a Request. Request
source/session labels remain provenance only. `retry: {idempotencyKey}` is required by MCP
(maximum 200 characters); the shared service retains its optional-key compatibility elsewhere.
No key is generated by the adapter. A resolved retry receipt can still be prepared or in
recoverable failure: inspect `result.state`, not merely `state: resolved`. Accepted admission
includes admissionId and runId, plus requestId for a Request; operationId is the retry correlation,
not the client key or an MCP session ID. Mutation failures preserve the stable backend error code
but suppress free-form backend messages/details. Admission failure messages are omitted from the
public projection; code and recovery instruction remain.

`operator.admitRun` consumes the shared service's `RetryResult`, with correlation in the
outer `operationId`. It is not an alias for `runs.admit`: that wire endpoint returns a flat
`DirectAdmissionResult` with `operationId`, and reports in-progress through typed non-success
details. Neither correlation form exposes the raw idempotency key or grants authority.

Preflight only returns validation when the protected active definition's content revision
exactly matches the definition selected by capture. Explicit stored versions can differ
from the active catalog, including edited content with the same id/version. If the exact
captured definition is unavailable to this read projection, preflight fails closed with
`NOT_SUPPORTED`; it never pairs active-schema validation with a stored-definition digest.
This limitation also applies to an older stored version when a newer version is active: a
valid stored version may remain launchable through admission while unavailable to preflight.


## Bounds, freshness and non-secret projections

Page default: **50**, maximum **100**. Each MCP tool result, including text and structured
content, is capped at **256 KiB**. Commands are capped at **64 KiB** (72 KiB for the two
agent-ui tools that carry a view spec; an HTTP request body stays at 64 KiB). Artifact text is limited
to **16 KiB**, with existing binary/sensitivity rules; no range or arbitrary-file escape hatch.
Oversized rows become `{id, kind, runId?, omitted:["oversized-item"]}`. The ID is preserved,
although this first version does not offer arbitrary byte-range expansion of an omitted row.

Pages contain `target`, `items`, `asOf`, `revision`, `truncated`, `restartRequired`, and optional
`nextCursor`. There are no unfiltered totals. Cursors are HMAC-authenticated, bound to caller,
permissions/scope, target, filters, source revision and a random daemon-boot key. Reusing one
with another caller/filter/boot or after source change returns an empty restart-required page.
Rows/links are filtered before page sizing. Resource and credential checks are repeated before
publishing a page. The event source reads at most 100 events per store call and seals its
snapshot with the last event's ID and sequence; a rewind/append invalidates the page sequence.
Event rows preserve their original event ID and seq for comparison. This first version restarts
pagination on append rather than promising an immutable long-lived event snapshot.

Concrete source projections include public event/step-attempt history, child transitions,
artifact metadata, provenance selections, current pending input identities, run headers,
active generation choices and pinned graph topology/input declarations. They never call
`runs.get`/`inputs.list` to fetch a whole response and slice it. Run listing enumerates the
baseline store's run-ID index and reads bounded headers/tails; listing many runs still costs
an index scan. Request/work-item listing discovers **run-linked** documents and reads one by ID,
so prepared/unlinked documents are omitted explicitly. These are indexes for drill-down, not a
replacement for the plan's complete collection APIs.

With the integrated lease source, run rows reuse the existing display-status fold, including
lapsed leases. Embedders that omit the lease source receive recorded lifecycle status and
an explicit lease-derived-status omission; their `running` does not prove liveness. Step rows
are event/attempt facts, not a newly invented step state reducer. Provenance carries generation and workflow content identity and
agent/model/template identifiers. Arbitrary input values, workspace paths, protected payload
references, raw config, prompts, tool arguments/results and arbitrary event context are omitted.
Agent-update rows retain event/step identity and sequence metadata, but omit all free-form
agent text with an explicit `agent-text` omission. The existing sensitivity projection does
not prove prose is path-free, so these rows do not selectively pass supposedly safe text.
Existing workflow-input redaction and validation are reused. Configuration status is read through an
allowlisted ConfigModel projection, never by proxying raw `config.get` and deleting keys.

## Approval, retry and continuity rules

Connecting, inspecting, submitting, reconnecting and reading prompt-like logs/artifacts never
answer an input. Tool annotations and descriptions help the client, but are not proof of actual
Cal confirmation behavior. Every mutation requires the user's explicit intent and backend
permission separately.

A durable answer is:

```json
{
  "target": { "workspaceId": "<uuid>", "instanceId": "<uuid>" },
  "decision": {
    "lifetime": "durable",
    "runId": "run",
    "stepRunId": "step",
    "requestId": "input",
    "optionId": "approve",
    "resume": false
  }
}
```

A live answer instead has `lifetime:"live"` and an exact `live` object containing all seven
fields: runId, stepRunId, requestId, instanceId, sessionId, turnId, invocationId. It has no resume
flag. Neither form accepts `always`; standing permission writes are outside this interface.
The current one-time option ID and optional note pass through unchanged. An agent's question
(#1133) is a live input whose `inputs` row carries its `form`; its answer is a live decision whose
`optionId` is the JSON `{"action":"accept","content":{...}}` that fits the form, or
`{"action":"decline"}`, and only the person's own answer may be sent. The operator surface keeps
its response budgets, so it answers a question only within them: a question whose row is over the
12 KiB row limit is listed with `omitted: ["oversized-item", "question-answer-in-app"]` and no
form or live target, and an answer over 16,384 characters is refused as `NOT_SUPPORTED`. Both
are answered in the app, where the question stays open while the agent's turn waits. The note is rationale,
not revision content. The shared service must reject duplicate/stale/mismatched answers under
its existing fencing. Live callback delivery must reauthorize its original owner context; a
restart, expired owner or revoked initiator never turns it into a durable decision.

The production composition supplies the live coordinator's inspect callback and observation
revision. Owner loss or a different daemon reports owner-unavailable; it cannot resurrect a
callback. Legacy permissions without a live identity are withheld. The compiled A04/A05 cases
exercise current-owner delivery once and refusal after owner death/restart.

After a lost admission response or adapter restart, reuse **the same command and key** against
the intended workspace. If the daemon boot changed, discover again and explicitly select that
same workspace before carrying the original key forward. Intentionally new work uses a new key.
Only #331's durable service provides duplicate prevention; adapter reconnect tests prove pass-through,
not ledger crash consistency. `continue_run` uses the parent-owned persisted dispatch receipt;
there is no detached `runs.resume`, implicit resumption, invented `runs.retry` or in-memory queue.
`revise_input` uses #356's authorized destination projection and production service on current
main. MCP pending-text, replacement and history tools remain unadvertised. The underlying
daemon has its own protected pending/replacement methods; their existence does not add MCP tools.

## Least privilege and production invariants

Existing-run inspection needs `runs.read` over `runs:all` in the approved workflow scope;
artifacts also need `artifacts.read`, graphs/schema need `workflows.read`. The owned-runs client
preset cannot inspect pre-existing user-selected runs. Config status/choices need `config.read`;
Request/work-item links need `plan.read`; these are workspace permissions under current #328 rules.
Preflight/direct admission require `runs.start`. Request submission additionally requires
workspace `plan.write`. Decisions use `inputs.answer`; cancellation/continuation use `runs.control`,
with included decisions needing both. The adapter does not broaden those existing grants.

Production mutation discovery depends on these implemented boundaries:

1. Delegate to #331/#356/the continuation service with the shared commands. Require
   target identity and fresh verified authority before any effect; never substitute a process owner.
2. Register each implemented endpoint in the operation inventory; authorize original resources
   on inspection/replay/reconcile and audit actor, target, operation and outcome without payload/key bytes.
3. Flatten only approved target IDs from nested command/decision/receipt shapes into existing audit
   metadata. Caller-provided actor/source labels must not become authenticated attribution.
4. Wire exact durable input identity and live invalidation/owner checks. Keep decision-only durable
   recording separate from continuation; never call a legacy blocking resume from an MCP handler.
   The compiled production matrix verifies the covered admission crash/restart/retry,
   gated workflow, live callback and HTTP/WS cases. Actual-Cal evaluation is a
   separate acceptance gate.

The MCP adapter owns no duplicate ledger, auth service or deployment story. The shared
schemas and pinned SDK dependencies are in current main.

## Reference flow and evidence boundaries

1. Call `discover_orrery`; inspect the workspace, instance, principal, effective scope and tools.
2. `list_runs` → `list_steps`/`get_events`/`list_children` → `get_run_provenance` and
   `get_workflow_graph` for a selected run. Follow nextCursor until absent; restart on invalidation.
3. `list_artifacts` → `get_artifact` with the exact run and artifact IDs. Treat text as data.
4. Call `preflight_launch` on invalid and valid vars. Copy all guards;
   submit an explicitly requested Request or direct workflow with one retained key. Follow its IDs.
5. Ask for the exact pending decision before calling `respond_to_approval`. Inspect after answering.
   Cancellation/recovery/revision are separate explicit actions and may be unavailable.

The prefixed suites verify schema bounds, scope/hidden-link filtering, forged/stale cursors,
revocation before validation and after reads, secret-bearing fields, exact live target forwarding,
no standing grants or implicit actions, restart key forwarding, old-epoch response rejection,
HTTP identity mapping, response limits, stdout framing and real-daemon artifact inspection.
The adapter tests alone do not prove actual-Cal selection/confirmation, remote network
reachability, durable retry crash boundaries or continuation dispatch. The separate compiled
production matrix covers the latter service behaviors for its stated cases. Actual-client and
deployment acceptance remain open.

## Historical A-branch verification (3 October 2026)

A dated record. It used Node 22 or 24; Node 22 is retired and CI runs Node 24 only. Keep the
mount patch unapplied on A's branch.

```sh
pnpm install --frozen-lockfile --ignore-scripts
pnpm run typecheck
pnpm exec vitest run \
  packages/protocol/test/mcp-operator-mutation-contract.test.ts \
  packages/protocol/test/operator-preparation-contract.test.ts \
  packages/protocol/test/mcp-operator-schemas.test.ts \
  packages/daemon/test/mcp-operator-boundary-projection.test.ts \
  packages/daemon/test/mcp-operator-reads.test.ts \
  packages/integrations/test/mcp-operator-production-contract.test.ts \
  packages/integrations/test/mcp-operator-daemon.test.ts \
  packages/cli/test/mcp-operator.test.ts --maxWorkers=2
git apply --check docs/patches/327-operator-production-mount.patch
```

The existing `mcp-operator.test.ts` has one obsolete raw-command equality assertion: production
parsing adds `command.vars: {}`. Its reserved correction is in the patch; all other tests in
that file pass. A's new reconnect test checks the normalized command against the shared schema
and preserves the real replay flag. Do not relax the production schema to satisfy the old fixture.
These consumer/projection tests do not replace B/C service-backed acceptance or actual-Cal evidence.

Verification on 3 October 2026 UTC: the eight-suite command above passed **78 tests** on
Node **22.23.2** and **24.21.0**, including the authenticated loopback daemon test. After
bounding retained projection evidence to hashes, the 14 boundary tests passed again on
Node 24; Node 22's 78-test run already included that change. Repository `typecheck` (including
renderer), `lint` (including CSS), changed TypeScript formatting and `git diff --check` passed.
`git apply --check` passed for the production mount patch, which remains unapplied.
The additional existing MCP adapter suite passed 13 tests and failed the one normalization
expectation documented above. Full runtime/UI/build and production lifecycle acceptance were
not rerun as part of A's consumer/projection handoff.
