# `@orrery/protocol`

The wire contract between the Orrery daemon (`orrery serve`) and its clients. Zod schemas, so
both ends validate at the boundary and the TypeScript types fall out of them. It depends on
`@orrery/core` for the domain types and on nothing else — a client that depends only on this
package cannot reach the engine, the stores or the transports (ADR 0008).

Everything below is exported from the package root. The held `feature/mobile-companion` branch speaks protocol **2.165**, as main does, plus its own 2.120-2.125 block below it
(`PROTOCOL_VERSION` in [`version.ts`](src/version.ts), which also holds the history of every
minor), store epoch `operator-journals-v4`.
Protocol 2.0 requires coordinated client/daemon upgrade: old closed capability/event
schemas cannot safely ignore the operator/admission/revision additions. Methods remain
conditional on installed providers, read-only mode and current caller authority; the
[method inventory](#method-inventory) says which conditions and which grant, for every
method a daemon can answer.
The archived [operator integration](../../docs/archive/runtime-operator-integration.md)
record keeps the dated composition and acceptance checkpoints. The root package version
alone does not identify a deployed build. Introduction versions below are history, not the
current handshake version. See [release history](../../CHANGELOG.md).

| Protocol | What it added |
| --- | --- |
| 1.7 | the v0.5.0 config, workflow and plan methods |
| 1.8 | maintenance admission and optional `hello.processId`; it is also the first to advertise the additive v0.6.0 fields that landed under 1.7: decision `resultIsPreview`, `runs.get.workflowPinned`, step `model`, workflow `pinned`, and `WORKFLOW_VERSION_NOT_FOUND` |
| 1.9 | authenticated clients, typed-input preflight and pinned launch guards |
| 1.10 | Request admission, configuration generations and `config.apply`, workspace/boot identity, and live callback fields |
| 2.0 | the operator, admission and revision capabilities and the `revision.recorded` event. A 1.10 client validates capabilities and events with closed schemas and cannot ignore them, so this is a major |
| 2.1 | the compatibility window: optional `hello.fallback` (#880). Also agent session slots (`sessionSlots` on `hello` and `agents.list`, #873) and scoped-capability manifests in preflight, provenance, config and workflows (#335) |
| 2.2, 2.3, 2.8 | `search` (#255) and `hello.deployment` (#879); the operations view's `runs.list` filters and `operations` field (2.3, #340); `runs.list` `cursor` paging (2.8, #340) |
| 2.4, 2.6, 2.7, 2.11 | delegation and protected launch values (#883, #363): `admissions.find`, `admissions.fence` and `ArtifactView.contentHash` (2.4); `runs.admit` `origin` and `hello.admitFields` (2.6), `gitRef` (2.7), `sensitiveVars` and `protectedValues` with `artifacts.get` `redacted` (2.11) |
| 2.5 | recovery (#357): `runs.recovery`, `runs.reviewEffect`, `runs.recover`, `checkpoint` on `RunSummaryView`, `reusedFrom`, `reusedChildren` and `effectReview` on `StepView`, and an optional `protocol` on `runs.events` and `subscribe` so a daemon withholds event types newer than the client reads |
| 2.6 | secret reference metadata: `secrets.list`, `secrets.check` (#336) |
| 2.7 | `hello.store` (#339) |
| 2.8, 2.12 | standing permission rules: rule lifetimes and previews (2.8, #702); `permissions.saveJudgedRule` and `judge.status` (2.12, #701) |
| 2.9, 2.10 | dry runs: `workflowDrafts.dryRun`, `runs.dryRunReport`, `RunSummaryView.dryRun` and the `runs.list` `dryRuns` filter (2.9, #183); `capabilities` on the `setWorkflow` draft operation (2.10, #335) |
| 2.13, 2.18, 2.19, 2.21 | delegation remotes: `remotes.list`, `remotes.enroll` (2.13, #1206), `remotes.binding` (2.18, #1229); behind the `tailnet-hosts` flag, remote pools on `agents.list` (2.19, #1237) and `remotes.tailnetBinding` (2.21, #1229) |
| 2.14 | `startedBy` and `cancelledBy` on `RunSummaryView` (#365) |
| 2.15, 2.16, 2.17, 2.20, 2.190 | project memory, behind the `project-memory` flag: the `memory.*` methods and the `memory.changed` notification (2.15, #1397), the `agent.memory.marked` event (2.16), the digest and proposal answers (2.17), pin suggestions and `memory.declinePin` (2.20), `memory.history` (2.190, #1407) |
| 2.30–2.41 | authoring, numbered on the held configuration branch: `workflowDrafts.create` and `listNew` (2.30), starters (2.31), dry-run prompts (2.32), `templates.create` (2.33), agent card fields (2.34), settings presentation (2.35), `agents.detect` (2.36), `templates.delete` (2.37), launch inputs on `setWorkflow` (2.38), `workflowDrafts.deleteWorkflow` (2.39) and `renameWorkflow` (2.40), `templates.rename` (2.41) |
| 2.61–2.74 | agent sessions, numbered on the held Claude Agent SDK (2.60 up) and Codex app-server (2.70 up) branches: judge `networkHosts` and advice kinds (2.61, 2.64, 2.72, 2.74), `runs.restoreFiles` and its events (2.63), step `forkedFrom` (2.66), live sessions `runs.liveSession` and `runs.controlSession` with the `agent.session.controlled` event (2.70 on main; 2.67 on the Claude branch), `AgentView.usageLimits` (2.73) |
| 2.75 | the configuration branch's 2.30–2.41 block landing on main. No message changes |
| 2.76 | the rename to Orrery: `orreryVersion` on `hello` and `operator.discover`, with the names from before the rename still sent and read until the next major |
| 2.77 | the `RETRY_EXPIRED` error code for a compacted idempotency key (#399) |
| 2.78 | `runs.admit` `expectedGitRefObject`, listed in `hello.admitFields` (#1852); from the feedback-triggers block, landing after 2.83 |
| 2.79 | feedback triggers, behind the `feedback-triggers` flag: `triggers.list` and `triggers.get`, paged and bounded to 256 KiB an answer, and the `triggers.changed` notification, with the `triggers.read` and `triggers.manage` permissions (#1852); from the feedback-triggers block, landing after 2.83 |
| 2.80 | the intake journal, behind the `feedback-triggers` flag: `intake.list` and `intake.get`, the feedback text only with `artifacts.read` as well (#1852); from the feedback-triggers block, landing after 2.83 |
| 2.81 | feedback triggers, behind the `feedback-triggers` flag: `triggers.setEnabled` (pause, resume, optional cancel, at the revision the caller read) under `triggers.manage`, and the optional `trigger` provenance on `RunSummaryView` (#1852); from the feedback-triggers block, landing after 2.83 |
| 2.82 | reserved for the feedback-triggers workstream, which may land after 2.83 |
| 2.83 | the coordinator, behind the `coordinator` flag: the `coordinator.threads.*`, `coordinator.send`, `coordinator.cancelTurn`, `coordinator.stop` and `coordinator.tools.*` methods under `coordinator.use`, and the `coordinator.changed` and `coordinator.update` notifications (#1880) |
| 2.84 | the coordinator's operator reads, behind the `coordinator` flag: a `status` filter on the `operator.page` runs collection, inputs across every visible run, the `agents`, `plans`, `planItems` and `schedule` collections with their `planId` and `itemId` filters and `OperatorRow` fields, and the `list_daemons`, `get_workflow_draft` and `get_dry_run_report` tools over existing methods (#1882) |
| 2.85 | the coordinator's action gate, behind the `coordinator` flag: `coordinator.actions.list` and `coordinator.actions.decide` under `coordinator.use` (deciding also needs the action's own method permission), a coordinator tool that changes anything answering `waiting` with an `actionId`, and the optional `via: { coordinator, action }` on a verified actor and on `RunSummaryView.startedBy` and `cancelledBy` (#1885) |
| 2.86 | the coordinator's messaging, behind the `coordinator` flag: `operator.liveSession` and `operator.controlSession` over the live session methods, `delivery` on the `runs.controlSession` result, `route` on `agent.session.controlled`, and the `get_agent_session`, `message_agent` and `set_session_control` tools (#1887) |
| 2.87 | the coordinator's run tools and admit field, behind the `coordinator` flag: `start_workflow`, `submit_request`, `cancel_run`, `continue_run`, the reconcile tools and the coordinator-only `resume_run` (over `runs.resume`) as approved actions; an optional `coordinator: { workspaceId, threadId, actionId }` on `runs.admit`, listed as `coordinator` in `hello.admitFields`; recorded on `run.created` and `RunSummaryView.coordinator` with the daemon's `attribution` (`verified` for its own coordinator's approved action, from `via`, or `caller-reported` for a `runs.admit` caller's statement). The public `operator.admitRun` and `operator.submitRequest` commands (and the MCP tools over them) do not take it (#1893) |
| 2.88 | mandates, behind the `coordinator` flag: `coordinator.mandates.list` and `coordinator.mandates.revoke` under `coordinator.use`; the coordinator-only `request_mandate` tool (always a card, `kind: "mandate"` on its action, approvable `narrow`ed, refusal reason `not-narrower`); the optional `mandates` on a thread summary, `mandateId` on a tool call's answer and `mandate` on `via` (verified actor, run views, audit). A covered call is decided by the mandate and made at once as its approver, rechecked at execution against the approver's current credential and the mandate's state; uncovered, expired, used-up, revoked or excluded calls are ordinary cards. Never publishing, answers, revisions, continuations, drafts or a linked daemon (#1894) |
| 2.89 | linked daemons, behind the `coordinator` flag (and, since #1908, the incubating `coordinator-remote` flag): `coordinator.daemons.list` under `coordinator.use` (this daemon and each `coordinator.linkedDaemons` remote enrolled for the coordinator, with link, reachability, last heard, protocol, credential expiry and the tools each offers, reached over the pinned route with the remote's own coordinator credential), and `coordinator` as an enrollment purpose: `purpose: "coordinator"` on `remotes.enroll` (issued by the remote from the `coordinator` preset, read-only, 90-day expiry, never pasted) and `purposes.coordinator` on `remotes.list` rows, both from 2.95's purposes. The outside MCP `list_daemons` is unchanged (#1898); from the coordinator's block, landing after the dashboard block (2.92–2.99): a client finds it by `hello.methods` and a row's `purposes`, never by the minor |
| 2.90 | the app relay to the bundled daemon, behind the `coordinator` flag (and, since #1908, the incubating `coordinator-remote` flag): `coordinator.relay.offer` and `coordinator.relay.result` under `coordinator.use`, socket-only, and the `coordinator.relay.call` notification, sent only on the offering connection. The app's connection becomes a linked daemon (`link: "relay"`) usable only by the offering person's coordinator threads while it lasts; it carries only `COORDINATOR_RELAY_METHODS` with a `coordinator` preset credential the bundled daemon issued, checked through the relay on every session. A start goes to the app as a `coordinator.relay.start` request the person approves in the app, which admits it with its own credential; `coordinator.relay.credential` on the bundled daemon issues and revokes the relay's credential. No listener is added (#1903); from the coordinator's block, landing after 2.106: a client finds it by `hello.methods`, never by the minor |
| 2.91 | watches and notifications on the coordinator thread view, behind the `coordinator` flag: the optional `watches` (run, conditions, state, times, end reason, latest fires as the daemon classified them) and `notifications` (`notify_user`, inert agent text, id-only link) on the thread view, whole and bounded beside every page; the optional `watching` and `lastNotification` on a thread summary; and `coordinator.watches.cancel` under `coordinator.use` (absent on `--read-only`), the owner's cancel of one watch, journaled as `cancelled`. The coordinator's watches minor (#1895), landing after 2.106 like 2.89 and 2.90 |
| 2.92 | the daemon dashboard's read contract, behind the `daemon-dashboard` flag: the packet envelope and section states (`dashboard.ts`), `dashboard.session` and `dashboard.overview` (#2004). The first of the dashboard block, 2.92–2.99 (#2002): numbered 2.150–2.158 on its feature branch and renumbered when it landed (#2020), above the coordinator's block 2.83–2.90 (2.89 and 2.90 still reserved then) and its watches minor 2.91 |
| 2.93 | the dashboard's row reads, behind the same flag: `dashboard.runs`, `dashboard.run`, `dashboard.attention` and `dashboard.agents`, the `RATE_LIMITED` refusal, and packet schema minor 1 (#2005) |
| 2.94 | the dashboard's invalidations, behind the same flag: `dashboard.watch` on the socket, the `dashboard.invalidated` notification and the `WATCH_LIMITED` refusal (#2007) |
| 2.95 | enrollment purposes on the remotes methods, behind the same flag: `purpose` (`delegation` or `dashboard`) and `expiresAt` on `remotes.enroll`, and a `purposes` record on `remotes.list` rows with each other purpose's enrollment state: credential id and expiry, never a token (#2011). No new method. Also the workspace proof, `POST /link/proof`: an uncredentialed request answered with a keyed value, so a daemon sends a credential it holds on another daemon only to the workspace that issued it |
| 2.96 | the hub's fleet, behind the same flag: `dashboard.fleet` and its `fleet` packet (packet schema minor 2), answered only by a daemon whose configuration lists `dashboard.members`: each member's last overview, how fresh it is (`current`, `stale`, `never`, `refused`, `identity-changed`, `unsupported`, or `forbidden` for a restricted caller) and a fixed word saying why (#2012) |
| 2.97 | the rest of the hub, behind the same flag: an optional `daemon` on `dashboard.runs`, `dashboard.run`, `dashboard.attention` and `dashboard.agents`, which a hub answers by making that one read of that member, with `member` beside the packet (packet schema minor 3); and `fleet` invalidations with `daemon` on `dashboard.watch` (#2012) |
| 2.98 | the owner's dashboard methods, behind the same flag: `dashboard.status` and `dashboard.sessions.list` (`config.read`), and `dashboard.sessions.revoke` (`config.write`, absent on `--read-only`): the dashboard's listeners and URLs, its role and members, and the open browser sessions by a public id that is never the cookie. Not a browser session's. A client reads `hello.methods`, not the minor (#2017) |
| 2.99 | approve-in-app sign-in, behind the same flag: `dashboard.signin.pending` (`config.read`), `dashboard.signin.deny` (`config.write`, audited) and `dashboard.signin.approve` (`permissions.grant` and `config.write`, every grant it issues and an unrestricted scope, rechecked inside the issuing transaction, under the credentials lock; audited), and the browser's `POST /dashboard/api/signin` and `/dashboard/api/signin/wait` routes. A browser shows a short code; the owner approves it, and the daemon issues a read-only credential bound to that browser's session, never sending a token anywhere. Absent on `--read-only`; not a browser session's. A client reads `hello.methods`, not the minor (#2018) |
| 2.100–2.105 | peer collaboration, numbered on the `feature/peer-collaboration` branch, landing after 2.106, behind the `peer-collaboration` flag: the reads `peers.participants.list`, `peers.messages.list`, `peers.messages.get`, the `peers.changed` notification and the `agent.peer.delivered` event (2.100, #377); `peers.messages.cancel` and the peer error codes `PEER_WIRE_ERROR_CODES` (2.101, #377); the delegation bridge's `peers.bridge.*` methods, the `collaboration` admit field and `peers.tool.call` on `/session-rpc` only (2.102, #376, #1855); `peers.steer`, an operator's guidance into a step's running turn (2.103, #1854); 2.104 reserved for the coordinator-agent thread; 2.105 spare |
| 2.106 | the `dashboard.signin.changed` notification, behind the same flag: the waiting approve-in-app sign-ins changed, so re-read `dashboard.signin.pending`. Store-wide subscriptions, `config.read`, only where `pending` is answered; no code, listener or address. Numbered after 2.100–2.105, which were reserved for peer collaboration and landed after it (#2018) |
| 2.120 | mobile devices, numbered on the held mobile companion branch (2.120 to 2.129) and behind the `mobile-companion` flag: the eight `devices.*` pairing, inventory and revocation methods, the `devices.manage` permission, and the `DEVICE_PAIRING` and `DEVICE_NOT_FOUND` error codes (#472) |
| 2.121 | the mobile read facade, on the same held branch and behind the same flag: `mobile.session`, `mobile.runs`, `mobile.run`, `mobile.attention` and `mobile.artifact` for a device credential holding `mobile.read`, the `MOBILE_UNAVAILABLE` error code, and `DevicePolicy.artifactBodies`, the owner's per-enrollment grant without which no artifact body text is sent to a phone (#472) |
| 2.122 | the device's feed, renewal and rate limits, on the same held branch and behind the same flag: `mobile.watch` (over `/socket`) and the `mobile.invalidated` notification it starts, `mobile.renew` against the enrolled device key, the `watch` capability, the `MOBILE_RATE_LIMITED` error code, and one socket per enrollment (#472) |
| 2.123 | mobile attention alerts, on the same held branch and behind the same flag: `mobile.pushRegister` and `mobile.pushUnregister` for a device credential holding `mobile.read`, the fixed alert payload, and push health on each `devices.list` device (#475) |
| 2.124 | mobile commands, on the same held branch and behind the same flag: `mobile.catalog`, `mobile.commandPrepare`, `mobile.commandSubmit` and `mobile.commandGet` for a device whose owner set the `commands` policy, the optional `confirmKey` on `devices.pairClaim`, the `MOBILE_COMMAND_REFUSED` error code, and the `commands` capability (#476). Numbered below 2.125 but built beside it: a client offers commands only to a daemon whose session lists the `commands` capability |
| 2.125 | retry-safe answer and cancel, from the same block but not mobile-specific: an optional `retry` key on `operator.answer` and `operator.cancel`, `presentationRevision` on durable decisions with the `INPUT_STALE` error code, and the `operator.commandStatus` read (#474) |
| 2.130–2.135 | hooks, behind the `hooks` flag, from the block reserved on `feature/hooks` (2.130–2.139), kept as numbered when the branch landed on main (PR 2221) rather than renumbered: the reads `hooks.list` and `hooks.get` with `HookView`, and the `hooks.changed` notification (2.130, #1938); the `hook.ran` event, `hooks` on an `agent.permission` rule and `context.hook` on a permission ask (2.131, #1938); `hooks.trust`, `hooks.revoke` and the codes `HOOK_UNTRUSTED`, `HOOK_REFUSED`, `HOOK_BLOCKED` (2.132, #1944); `hooks.test` (2.133, #1944; runs the real program, offered only with an authoritative writable-roots check; `orrery serve` offers it where it wires live dispatch); `hooks.deliveries.list` and `hooks.deliveries.retry` (2.134, #1944); the `hook` variant of `via` (`{ hook, delivery }`) on the verified actor of run events and on `startedBy`/`cancelledBy`, withheld from older readers (`actorForReader`), and `mcp`/`orrery` handler kinds (2.135, #1943). 2.136 is reserved for the relay; 2.137–2.139 spare |
| 2.140 | agent-designed UI, behind the `agent-ui` flag, numbered on the held `feature/agent-ui` branch in its own block (2.140–2.149, #1963) and landed on main after 2.160 without renumbering: view spec v1 with its component and data-source catalogs, `ui.catalog`, `ui.views.validate` and the permission `ui.read` (2.140, #1965); a person's own views, `ui.views.list`, `get`, `save`, `activate`, `pin`, `unpin`, `rename` and `delete`, the notification `ui.changed` and the permissions `ui.propose` and `ui.manage` (2.141, #1967); `ui.data.query`, a view's data read as its viewer, the permission `ui.data.read` and the error code `UI_RATE_LIMITED` (2.142, #1968); a person's comments on a view, `ui.feedback.list`, `add` and `resolve`, `addresses` on a save and `openFeedback` on a view summary (2.143, #1972); an agent's tools over the same methods in the shared operator registry, with the verified route in a revision's `author.via`, `threadId` on a view summary and as a `ui.views.list` filter (2.144, #1973); view spec 1.1 inside the same methods, with the `timeline`, `workflow-graph` and `dependency-graph` kinds and the sources `runs.countByTime`, `plan.dependencies`, `workflow.nodes` and `workflow.edges` (2.145, #1976) |
| 2.160 | the `container` kind of `hello.deployment` (`{ kind: "container", image, digest? }`, `ContainerDeploymentSchema`), reported by a daemon in Orrery's server image behind the `docker-images` flag, to a caller holding `config.read`; `deployment` becomes a union on `kind`, and a container deployment is withheld from a client older than 2.160 (`deploymentForReader`) (#1866). Assigned: main jumps from 2.135, 2.136–2.139 stay with the hooks block, and 2.140–2.159 were unused on main then (agent-ui's 2.140–2.145, above, landed after) |
| 2.161 | Optional `includeModels` on `agents.ping` returns the session’s advertised model IDs and names. An empty list means none were offered. Older daemons omit the field (#2260). |
| 2.162 | `guidance` (`held`, then `sent` or `dropped`) on the `agent.session.controlled` run-log event, behind the `coordinator` flag: how a steer held for an ACP step's next prompt came out (#1888). Numbered while 2.161 was assigned to model discovery, so a daemon at 2.162 from before that landed does not have 2.161 |
| 2.163 | hooks, behind the `hooks` flag: `context.hookNotes` on a permission ask (`HookAskNotesSchema`), the note each `permission.request` hook answered `continue` with, by hook reference and id, redacted of the run's secrets, at most 500 characters and 8 notes; its own key beside `context.hook`, so an older client ignores it (#2251). 2.161 is assigned to #2260 and 2.162 to #1888 |
| 2.164 | coordinator-designed views, behind the `coordinator` and `agent-ui` flags: a `propose_ui_view` action's arguments carry the daemon's reading of the proposal under `proposed` (`CoordinatorProposedViewSchema`: new or revision, the title, every bound source with the permission its read needs, and how many notes, components and addressed comments it has), so the approval card draws that rather than the spec; `get_ui_feedback` joins the operator tools over `ui.feedback.list`; a revision the coordinator's gateway saves for an approved action names that action in `author.via.actionId`. Additions (#1974) |
| 2.165 | an optional `usage` on the `operations` of a `runs.get` (`RunUsageViewSchema`): what the run's own agent sessions reported spending, per currency, with how many of them that counts; absent when the run has more reports than the daemon reads (#1820). `operations.facets.usage` stays `unavailable` for older clients. Numbered while 2.164 was assigned to #1974, so a daemon at 2.165 does not by that alone have 2.164 |
| 2.166 | peer collaboration, behind the `peer-collaboration` flag: live presence on `peers.participants.list` (the values the schema always had, where an open participant read `unknown`); `peers.changed` also sent for presence-only changes, coalesced per scope, with the optional `reason: "presence"` and a `mailboxSeq` that may repeat; and a `peers.messages.list` cursor that names the last message handed out rather than a row count, so a write between pages neither repeats nor skips one (#2254). Landed after 2.168 |
| 2.168 | mobile companion, behind the `mobile-companion` flag: Firebase Cloud Messaging as a second push provider. `mobile.pushRegister` also takes `{ provider: "fcm", token, topic }` (no `provider` is APNs), FCM data messages carry `mobilePushFcmData`, and push health in `devices.list` gains optional `provider`, `acceptedBy` and `lastErrorReason` (`provider-not-configured`, `provider-rejected-config`) (#1848). 2.164-2.167 are assigned to other changes |
| 2.171 | mobile companion, behind the `mobile-companion` flag: `devices.setMode` (`devices.manage`), which sets an enrollment's mode alone and keeps the artifact-body grant the daemon holds, in the same transaction. `devices.setPolicy` still replaces the whole policy, so omitting `artifactBodies` withdraws it. A client reads `hello.methods`, and refuses the mode toggle on a daemon without `devices.setMode` (#476). 2.169 and 2.170 are assigned to #701 |
| 2.172 | mobile companion, behind the `mobile-companion` flag: phone gates. A `gate` marked `phone: continue-or-stop` whose graph proves one option continues past it and the other stops the run gains an optional `phoneGate` (`shape`, `workflowId`, `stepName`, `continueOptionId`, `stopOptionId`) on `OpenInputView`, and on the mobile attention item and answer presentation for a device that may answer it; `ANSWER_CONTINUE` and `ANSWER_STOP` join `MOBILE_CONSEQUENCES`. Clients detect it by the member, not by the minor (#476). Landed after higher minors (2.179 and later), so a daemon at 2.173 or later does not by that alone have it |
| 2.173 | evals, behind the `evals` flag: `RunSummaryView.evalTrial`, which marks a run as part of an eval trial, and the `evalTrials` filter on `runs.list` and `inputs.list`, which leave trials out unless asked (#2465). 2.172 is assigned to #476. Landed after 2.179 |
| 2.174 | evals, behind the `evals` flag: the reads `evals.suites.list`, `evals.experiments.list`, `evals.experiments.get` (with the report) and `evals.trials.list`, under `runs.read` (#2474). Landed after 2.200 |
| 2.175 | evals, behind the `evals` flag: `evals.plan`, `evals.start` and `evals.regrade` under `runs.start`, and `evals.cancel` under `runs.control`; absent on `--read-only`, and a person's alone (#2474). Landed after 2.200 |
| 2.176 | evals, behind the `evals` flag: the `evals.changed` notification (#2474). Landed after 2.200 |
| 2.177 | evals, behind the `evals` flag: `evals.suites.get`, `evals.suites.choices`, `evals.suites.check` and `evals.suites.save` under `config.write`, and `evals.cases.fromRun` under `runs.read` and `artifacts.read`; absent on `--read-only`, and a person's alone (#2476). Landed after 2.200 |
| 2.179 | one-off workflows, behind the `one-off-workflows` flag: `RunSummaryView.oneOff`, which marks the root run of a graph the coordinator wrote for one task, and `RunSummaryView.turnLimit`, the most agent turns its run tree may take (#2440). 2.172-2.178 are assigned to other changes |
| 2.180 | feedback triggers, behind the `feedback-triggers` flag: `triggers.settleEffect` (`triggers.manage`), which stops a push or comment whose outcome Orrery cannot decide, so its pull request can take new feedback, and the effect reason `settled-by-person` (#454). Landed after 2.201, so ask `hello.methods` for it. |
| 2.181 | live sessions: optional `tasksUnavailable: true` in the diagnostics of `runs.liveSession`, when the agent did not list its background tasks. A Codex app-server session reports its background terminals as `tasks` and takes the `stop-task` control (#1652). Landed after 2.200, so ask for the field, never the minor |
| 2.182 | a new source for `workflowDrafts.create`: `from: { kind: "run", runId }` makes a draft of the graph a one-off run recorded, and `workflowDrafts.listNew` answers the optional `sources`, the kinds of `from` the daemon takes (#2446). A client offers a run only where `sources` has it: 2.183, 2.193 and 2.200 landed first, so the version does not say |
| 2.183 | the optional `reads` on `hello`'s params: the protocol whose replies the client can parse, its build's own version. `protocol` stays the oldest daemon it works with, so it could not say this, and the `container` kind of `hello.deployment` (2.160) reached no client. It decides only what the answer may carry, never compatibility; an older daemon ignores it (#2380). 2.172–2.178 and 2.180–2.182 are assigned to other work: ask `hello.methods` for what they add |
| 2.185 | an optional `tokens` on the `usage` of a `runs.get`'s `operations` (`RunTokensViewSchema`): the input, cached input and output tokens the run's own agent sessions reported, how many sessions that counts and how many of those leave work out; and `tokens` beside `cost` on an `agent.update` (#345). 2.172-2.178, 2.180-2.182 and 2.184 are assigned to other changes |
| 2.186 | the usage ledger, behind the incubating `usage-ledger` flag: `usage.summary` (`runs.read`), what the agent turns of a window used, in total and by agent, model, project, account, workflow or step, with reported, estimated, charged and unknown figures apart (#345). Landed after 2.201, so read `hello.methods`, never the minor |
| 2.187 | the daemon dashboard, behind the `daemon-dashboard` flag: optional `configuredMembers` in a hub's `dashboard.fleet` packet (dashboard schema minor 4), the member ids its saved configuration lists while they are not the ones the running daemon reads, so a restart is pending (#2331). 2.184-2.186 are assigned to other changes. It landed after 2.200, so ask for the field, never the minor |
| 2.188 | agent-designed UI, behind the `agent-ui` flag: an optional `subject` (`{ idKind, id, workflowId? }`) on the `rows` of a `ui.data.query` answer, the one object every row belongs to. Sent for `run.steps` (the run, with the workflow it ran) and `workflow.nodes` (the workflow), so a client can open the step or the node a row names (#2253). The view spec stays 1.1. 2.180-2.182 and 2.184-2.187 are assigned to other changes. Landed after 2.200 |
| 2.189 | what answers in a coordinator thread, behind the `coordinator` flag: the optional `host` (`agentId`, `model`) on an open thread's view, and on `coordinator.threads.list` with the agent alone. The agent is the one configured now and the model the one the thread's session last reported; a `host` without `agentId` means no coordinator agent is configured, and no `host` an older daemon (#2255). 2.172–2.178, 2.180–2.182 and 2.184–2.188 are assigned to other changes |
| 2.192 | removes `templates.assign`, which rewrote a workflow file outside its draft (#1810); a client reads `hello.methods`, where it was already absent on a read-only daemon. `inputs.answer`'s recorded-but-not-continued refusal gains `details.executionDenied: "AUTH_FORBIDDEN"`, for the run's own principal, when the credential running the run was narrowed rather than revoked (#409). 2.180-2.191 are assigned to other changes |
| 2.193 | remote files, behind the `remote-files` flag: `files.stat` and `files.read`, a file's bytes in pieces of at most 1 MiB, each of exactly the version its hash names, and the error code `FILE_CHANGED` (#2534). A file is named by a `FileRef`; the one kind so far is an artifact. Ask `hello.methods` for the two. 2.180-2.192 belong to other changes |
| 2.194 | remote files, behind the `remote-files` flag: the pictures and audio an agent returned. The update of an `agent.update` event gains optional `media` (`id`, `mediaType`, `size`, `contentHash`, optional `name`) and `mediaOmitted` (`reason`, `detail`), and a `media` file ref (`runId`, `mediaId`) names one for `files.stat` and `files.read` (#2536). Those methods are 2.193 (#2534). 2.180-2.193 are assigned to other changes |
| 2.195 | remote files, behind the `remote-files` flag: a `workspace` file ref (`runId`, optional `stepRunId`, `path`) names a file in the folder a run works in, for `files.stat` and `files.read`. It needs the new permission `files.read` beside `runs.read`, and what is not served is refused with the new error code `FILE_NOT_FOUND` (#2539). `operator.discover` gains the optional `scope.allPermissions`: `scope.permissions` holds at most 32 and leaves out what was added since. 2.180-2.194 are assigned to other changes |
| 2.196 | remote files, behind the `remote-files` flag: `files.list`, the files of a run or of one of its steps, a page at a time: what it delivered, what its agents returned, and the files in the folder it worked in that its file tools wrote or git calls changed (#2544). Names and refs, never contents. `artifacts.read` and the run; without what a `workspace` ref needs the last kind is left out with `withheld: true`. 2.180-2.195 are assigned to other changes: ask `hello.methods` |
| 2.197 | the files of a run on the daemon dashboard, behind both the `daemon-dashboard` and the `remote-files` flag: `dashboard.files` and its `files` packet (packet schema minor 5), a run's deliverables and the pictures and audio its agents returned, under `artifacts.read`, each with an opaque `file` or the sentence that says why it is not sent; a hub relays the list without `file`; and optional `files: true` on the `session` packet of a daemon that answers it. The bytes come from `GET /dashboard/api/files/<file>` under the session cookie, not over RPC (#2547). 2.195 and 2.196 are assigned to other changes |
| 2.198 | the pictures and files of a run on a paired phone, behind the `mobile-companion` and `remote-files` flags together: `mobile.fileStat` and `mobile.filePiece` (pieces of at most 256 KiB, each of exactly the version its hash names) for an `artifact` or `media` ref, the session capabilities `files` and `fileBodies`, and optional `files` on the run of `mobile.run` and on `mobile.attention` items (#2548). 2.195-2.197 are assigned to other changes |
| 2.199 | remote files, behind the `remote-files` flag: optional `knownHash` on `files.stat`, the version the caller has, answered `{ unchanged: true, contentHash }` while the daemon would send that very one (#2545). The params are strict, so a daemon that takes it lists `knownHash` in the new `hello.fileFields`; ask that list and not the minor. 2.180-2.198 are assigned to other changes |
| 2.200 | CPU and memory of a Windows or macOS daemon's machine in the `operator.hostResources` snapshot: the sources `node-os-cpus` and `node-os-memory`, and `memory.freeBytes` of null where the system reports available memory only (Windows). The snapshot is a closed shape, so they are sent only to a client that asks with the new optional `protocol` parameter at 2.200 or later; anyone else gets both as `unsupported`, as before. `dashboard.overview` takes the same parameter, which a hub sends when it reads a member. A daemon that takes the parameter lists the method in the new optional `hostReadingMethods` of `hello` and `operator.discover`; any other refuses it (#1819). Ask that list, never the minor. 2.184-2.199 are assigned to other changes |
| 2.201 | hooks, behind the `hooks` flag: `hooks.test` may answer `containment: "job-object"`, the Windows route, and its answer, a delivery of `hooks.deliveries.list` and `hook.ran` may carry `assurance: "job"` beside `completion: "observed"` (the hook's Job Object was shown empty; accepted, but not `verified`). The two answers' schemas are strict, so both values go only to a client that sends the new optional `assurance: true`; anyone else, and any `hook.ran` reader without the field, sees the bare `observed`. A daemon without the parameter refuses it, so a client sends it only to one whose `hello.hookFields` lists `assurance`, whatever its minor (#2073). 2.172–2.178, 2.180–2.182 and 2.184–2.199 are assigned to other work |

**A minor is not always an order.** 2.83 was numbered while 2.78–2.82 were held for another
workstream, so a daemon at 2.83 does not by that alone have what those minors add (2.78–2.81 landed after it; ask `hello.admitFields` or `hello.methods`). Likewise the dashboard block (2.92–2.99) landed while 2.89–2.91 were still held for the coordinator, so a daemon at 2.92 or above does not by that alone have them (2.89, 2.90 and 2.91 landed after it; ask `hello.methods`, or for 2.91's fields, the thread view), and 2.106 was numbered while 2.100–2.105 were held for peer collaboration. Agent-designed UI (2.140–2.145) landed after 2.160, so a daemon at 2.146–2.160 from before that landing has none of it; ask `hello.methods` for `ui.*`, and `ui.catalog` for the spec version. The 2.30–2.41 block was numbered on a branch held apart
from main, which went on to 2.74 without it. A daemon at 2.42–2.74 is main from before the
landing and has none of that block; a client that gates a block feature on the version asks
for 2.75.

**Sixteen template and workflow-draft methods arrived inside 2.0.** Eight
[`templates.*`](#template-authoring--templates) methods (`get`, `history`, `validate`,
`preview`, `variant`, `save`, `assign`, `publish`) and eight
[`workflowDrafts.*`](#workflow-drafts--workflowdrafts) methods (`get`, `open`, `apply`,
`undo`, `redo`, `review`, `publish`, `discard`) joined the method table after
`PROTOCOL_VERSION` became 2.0, and the minor was not bumped for them, although
`version.ts`'s own rule bumps the minor for added methods. So "2.0" does not say whether a
daemon has them: a 2.0 daemon built before them answers `PROTOCOL_METHOD`. The later
additions to both families did bump the minor (see the table). Ask `hello.methods`, which is
the check that matters anyway.

## Transport

`POST /rpc` with one **request** envelope, answering with one **response** envelope;
`GET /health` for supervisors. `WS /socket` is the same dispatch **plus** the direction HTTP
has not got — the daemon speaking first, in `notification` envelopes.

```ts
{ kind: "request",  id, method, params? }
{ kind: "response", id, ok: true,  result }
{ kind: "response", id, ok: false, error: { code, message, details? } }
{ kind: "notification", method, params? }
```

`code` is a plain string, so a newer daemon's codes still parse. It is either an
`OrreryErrorCode` from `core` (`RUN_STATE`, `NOT_SUPPORTED`, `WORKFLOW_INPUT_INVALID`, …) or
one of the protocol-only codes in [`errors.ts`](src/errors.ts), which exist only between
processes: the three `PROTOCOL_ERROR_CODES` (`PROTOCOL_VERSION`, `PROTOCOL_METHOD`,
`PROTOCOL_MESSAGE`), the three `AUTH_ERROR_CODES` (`AUTH_REQUIRED`, `AUTH_INVALID`,
`AUTH_FORBIDDEN`, [below](#authentication-and-typed-preflight-19)), and the five the control
methods add (`CONTROL_ERROR_CODES`):

| code | means | `details` |
| --- | --- | --- |
| `INPUT_ANSWERED` | somebody answered that question already | `requestId`, `runId`, `answer` |
| `INPUT_OPTION_UNKNOWN` | not an option this question offers | `requestId`, `options` |
| `RUN_NOT_WAITING` | the run is not parked on anything, or has finished | `runId`, `status` |
| `RUN_LEASED_ELSEWHERE` | another **live** process is interpreting it | `runId`, `holder`, `pid`, `host`, `renewedAt` |
| `CONFIG_STALE` | the file moved under the edit; a refusal, never a merge | `document`, `expectedRevision`, `actualRevision` |

They exist because a screen has to tell them apart, and the engine says `RUN_STATE` to
the first four — the right shape for a CLI that prints a message, the wrong one for a client
that branches. Invalid params are `PROTOCOL_MESSAGE` with the Zod issues in `details`.

**The `PROTOCOL_VERSION` code is a client's, not the daemon's.** No daemon path sends it.
A daemon answers a `hello` it is not compatible with by `NOT_SUPPORTED`, with both versions
in `details` (see [`hello`](#hello--every-connection-opens-with-it)). `PROTOCOL_VERSION` is
the code a client raises locally when the `hello.protocol` it got back is not one it
accepts: the app's daemon client, the MCP operator backend and `orrery revisions` all do so.

The `PROTOCOL_VERSION` constant is `{ major, minor }`: `major` changes when a message changes
shape or meaning, `minor` when messages or fields are added. Compatible when the majors match
and the daemon's minor is at least the client's (`isCompatible`).

**A `/rpc` body is at most 1,000,000 bytes.** The daemon stops reading at that point and
answers HTTP 413 with `{ kind: "response", id: 0, ok: false, error }`, where `error` is
`INTERNAL` "body too large". The id is `0` because the envelope was never parsed. A
credential refusal comes earlier, from the headers alone, and never reads the body (see
[security](../../docs/daemon-security.md#http-rpc)).

A client that only reads never opens a socket: `hello` and every read method work over
`/rpc` with none. `DaemonHandle.socketUrl` is present only when the daemon was given an
engine feed, and `socketUrlFor(httpUrl)` derives it (`http`→`ws`, `https`→`wss`, plus
`SOCKET_PATH`).

## Authentication and typed preflight (1.9)

The default daemon requires a bearer credential on `/rpc` and `/socket`. HTTP uses
`Authorization: Bearer <token>`; WebSocket uses subprotocols `orrery.v1` and
`orrery.bearer.<token>`. Tokens must never be placed in URLs. `/health` remains an
unauthenticated `{ok:true}` liveness response without resource or identity details.

From 2.95, with the experimental `daemon-dashboard` flag on, a token-mode daemon also answers
`POST /link/proof` (`LINK_PROOF_PATH`) without a credential, on its TCP listener: the workspace
proof (#2011). The request names a credential's public id (`orrery-link-credential`) and a
32-byte base64url nonce (`orrery-link-nonce`) in headers and has no body. The answer is
`{ "proof" }` (`LinkProofResultSchema`): HMAC-SHA256, base64url, keyed with the SHA-256 of that
credential's secret half, over `orrery-link-proof-v1`, the id, the nonce and the daemon's
workspace id, joined by newlines. A daemon that holds a credential on another daemon checks it
against the workspace it enrolled before it sends the credential. The answer names no workspace
and is the same response shape for an id the daemon does not hold. It is answered only to a
loopback peer (anything else is 403) and at most 60 times a minute across every asker (past
that, 429 `RATE_LIMITED` with `Retry-After`). With the flag off, and on a daemon before 2.95,
the path is not found.

Missing credentials produce `AUTH_REQUIRED` (401). Invalid, malformed, expired and revoked
credentials produce the same `AUTH_INVALID` (401), without reason-specific details. An
operation refusal is `AUTH_FORBIDDEN` in the normal response envelope; inaccessible and
absent protected resources have matching not-found responses. WebSocket authority is
rechecked for messages, notifications and idle connections; expiry/revocation closes with
4401. Reconnect/replay reauthorizes rather than retaining an old principal.

`workflows.validateInputs` takes `{workflowId, version?, vars?}` and returns
`{workflowId, version, revision, validation}` without echoing resolved values. Access
requires launch authority (`runs.start`) and workflow scope before resolution/validation.
It is implemented and advertised, not reserved: the method table installs it whenever a
workflow-input model is wired, `orrery serve` always wires one, and `hello` then lists the
method and the `workflows.validateInputs` capability to a caller holding `runs.start`.
Discover it through `hello.methods`, like everything else. The result's version
and revision are forwarded as `runs.start.workflowVersion` and
`runs.start.expectedWorkflowRevision`. A stale revision is `WORKFLOW_INVALID`; input
failures are `WORKFLOW_INPUT_INVALID` with `{errors, warnings}`. Read-only mode may offer
preflight but still omits `runs.start`.

The archived [runtime foundation integration](../../docs/archive/runtime-foundation-integration.md)
record covers token-file migration, protected execution state and standing-permission
failure semantics as they were integrated.

## Maintenance admission (1.8)

The standard daemon installs `maintenance` independently of `runs.control`, including
in read-only mode; discover availability through `hello.methods`. `hello.processId` is
optional supervisor identity, not caller authentication. Both maintenance methods need
`daemon.maintenance`.

```ts
params: { action: "prepare" | "resume"; token: string } // nonempty token
result: { ready: boolean; active: string[] } // active method names, not run IDs
```

`prepare` closes admission only when no wrapped calls remain active; otherwise it returns
`ready: false` and the active methods for the supervisor to drain/retry. Once held,
another token is refused with `PROTOCOL_MESSAGE` ("Another updater owns admission").
`resume` clears that in-memory token and returns `ready: false`. Invalid parameters also
use `PROTOCOL_MESSAGE`. This counts in-flight method calls, not all persisted run states.

This method does not install software or accept paths/commands. The token coordinates
updaters; general HTTP/WS authentication and `daemon.maintenance` authorization now
apply separately ([security](../../docs/daemon-security.md)). The supervisor must
also check run/update readiness and daemon ownership as described in [Updating](../../docs/UPDATING.md).
See [schema](src/maintenance.ts) and [admission implementation](../daemon/src/maintenance.ts).

### `maintenance.runtime` — exact-target idle proof, drain and defer

```ts
target: { workspaceId; instanceId; processId } // hello.identity plus hello.processId

params: { action: "prepare" | "resume"; token; target }
result: { proof: "runtime-v1"; target; outcome: "held" | "blocked" | "released";
          active: RuntimeActivityReason[] }

params: { action: "drain" | "defer"; token; target }
result: { proof: "runtime-drain-v1"; target; outcome: "draining" | "held" | "blocked" | "released";
          active: RuntimeActivityReason[]; unfinished: { status; count }[]; truncated: boolean }
```

`RuntimeActivityReason` is `rpc`, `execution`, `callback`, `renewal`, `dispatch`,
`continuation`, `recovery` or `unavailable`. The legacy method counts RPC calls; this one also
proves the runtime behind them is idle. It is installed only when the daemon's live
execution runtime is completely bound: token mode, a daemon identity, and the Request,
admission and continuation services on that one runtime, which a writable token-mode
`orrery serve` provides. A `--read-only` daemon therefore has `maintenance` and not
`maintenance.runtime`. A `target` other than this process's, or a token other than the one
holding admission, is refused with `PROTOCOL_MESSAGE` ("Runtime target changed", "Another
updater owns admission"). Once a runtime proof holds admission, the legacy `maintenance`
is refused too ("Runtime admission requires its proof method").

- **`prepare`** answers `held` only when nothing is active, neither an RPC call nor any
  runtime activity; otherwise `blocked`, with the reasons in `active`. `held` closes every
  wrapped method.
- **`resume`** releases a held proof and answers `released`. A draining owner uses `defer`.
- **`drain`** closes *new* admission at once, even while work is active, and leaves
  existing work running. It answers `draining` with the live activity reasons, and once
  there is none, with an aggregate `unfinished` count per status (`created`, `running`,
  `waiting`, `paused`) of runs not yet finished. When nothing is left it seals every
  wrapped method and answers `held`. The daemon does not poll: the owner calls `drain` again
  to observe. An inventory that fails, takes longer than a second or covers more than 4,096
  runs comes back `truncated: true` with `unavailable`, and cannot become `held`.
- **`defer`** releases a still-draining fence. It cancels and settles nothing.

Only a target-matching `released` proves release. Treat every other answer, `blocked`
included, as leaving an earlier hold in place. The archived
[update drain](../../docs/archive/implementation/mac-update-drain.md) note has the full
contract as it was written.

### What closed admission refuses

A wrapped method refused by admission fails with `PROTOCOL_MESSAGE` ("Update admission is
closed; retry later"). `hello`, `subscribe`, `unsubscribe`, `maintenance` and
`maintenance.runtime` are never wrapped. The new-admission methods are `runs.start`,
`runs.admit`, `requests.submit`, `operator.admitRun`, `operator.submitRequest`, `evals.start` and
`evals.regrade`; every other method in the table is existing work. An eval experiment under way
starts no further trial while new admission is closed.

| Admission is closed by | New admission | Existing work |
| --- | --- | --- |
| a `maintenance` `prepare` hold, `ORRERY_MAINTENANCE_TOKEN`, or a `held` runtime proof | refused | refused |
| a `maintenance.runtime` `drain` still `draining` | refused | admitted |
| a file at `ORRERY_ADMISSION_FILE` | refused | refused |
| the durable new-admission gate | refused | admitted |
| the durable existing-work gate | refused | refused |

A drain keeps answers, resumes, continuations, receipt reconciliation and reads available,
so that the existing work can finish. The two durable gates are callbacks `orrery serve`
derives from its update-window ownership
([`update-bootstrap.ts`](../cli/src/update-bootstrap.ts)); each closes independently of any
token, and a gate that throws counts as closed.

`orrery serve` reads two environment variables for an update supervisor:

| Variable | Effect |
| --- | --- |
| `ORRERY_MAINTENANCE_TOKEN` | The daemon starts with admission already closed and held by this token, as if `maintenance` `prepare` had succeeded with it. Every wrapped method, and the daemon's own continuation recovery, waits until the same token sends `maintenance` `resume`. `maintenance.runtime` cannot take the hold over (its `prepare` and `drain` answer `blocked`), and any other token is refused. |
| `ORRERY_ADMISSION_FILE` | A path. While anything exists at it, every wrapped method is refused, `maintenance.runtime` answers `blocked` with `unavailable`, and no token can reopen admission. Removing the file lifts this gate. The Debian release tool ([`orrery-release.py`](../../tools/deploy/orrery-release.py)) starts the daemon with this pointing at its pending-activation record, so a daemon restarted mid-activation stays closed ([Updating](../../docs/UPDATING.md)). |

## Conventions the read methods share

- **Display read models, not `RunState`.** A result carries what a screen renders — a name,
  a status, a duration — not the engine's record for a client to fold itself.
- **`asOf`.** Every result carries the daemon's clock. Elapsed times (`durationMs`,
  `waitingMs`) are measured against it, so a client with a skewed clock still shows the
  truth and a screen can say what it is current as of.
- **Sequence numbers are the cursor.** `lastSeq` is a run's highest event sequence number;
  it is what the status bar shows and what `runs.events` pages on.
- **Missing is not invented.** A run whose log is gone is left out of a listing, and shown
  as `stale` under its id where a parent still points at it.

## The eight statuses

`DisplayStatus` is the one status vocabulary on the wire: `running`, `waiting`, `succeeded`,
`failed`, `cancelled`, `blocked`, `held`, `stale` — the same list, in the same order, as
`runStatus` in `packages/design/semantics.json`, which is what draws them. The engine's
`RunStatus` (7) × `RunOutcome` (3) and `StepStatus` (7) fold onto it here, once, in
`status.ts`; `displayStatusForRun` and `displayStatusForStep` are exported for the daemon
and tested in `packages/protocol/test/status.test.ts`.

| engine | display | why |
| --- | --- | --- |
| `completed` + `success` | `succeeded` | |
| `completed` + `failure` / `cancelled` | `failed` / `cancelled` | a workflow may end deliberately in failure |
| `failed`, `cancelled` | `failed`, `cancelled` | |
| `paused` | `waiting` | the engine parks a whole run only for a person |
| `waiting` on `human-input` | `waiting` | a person is being asked |
| `waiting` on `dependencies` / `plan` | `blocked` | nothing is wrong and nobody is being asked |
| `waiting` on `agent-turn` / `child-run` | `running` | the run is working |
| `created` | `blocked` | it exists and nothing has started |
| `created`/`running`/`waiting` with `leaseLapsed` | `stale` | nothing is driving it |
| step `scheduled` | `blocked` | |
| step `skipped` | `cancelled` | a branch never taken is not a fault |

`leaseLapsed` is the caller's to supply. The daemon's read model sets it for a `running` or
`waiting` run whose lease is lapsed *or absent*, and never for a `created` run, so a daemon
read shows a `created` run as `blocked`; the fold itself sends any of the three to `stale`.

`held` is never produced from a run: it is the plan surface's word for an item restrained by
risk appetite, and belongs to the plan methods.

## Method inventory

Every method in the [operation matrix](../daemon/src/auth/operations.ts) (`OPERATIONS`), with
the operation grant it gives the method and what has to be wired for the daemon's
[method table](../daemon/src/methods.ts) (`methodsFor`) to install it at all. On a token daemon, a method
that is not installed answers `PROTOCOL_METHOD` to a caller holding its grant, and
`AUTH_FORBIDDEN` to one who does not (see [`hello`](#hello--every-connection-opens-with-it)).
`hello.methods` is this table cut down to what is installed and what the caller holds. The
[security matrix](../../docs/daemon-security.md#permission-matrix) adds each method's
resource check and audit class.

The conditions use these words:

- **store**: the daemon serves a store. Without one it installs only rows that do not say so.
- **writable**: not `orrery serve --read-only`. A read-only daemon has no control model and
  omits every row that says so.
- **token**: token authentication, the default `orrery serve`. An explicit
  `--unauthenticated-loopback` daemon installs none of the rows that say so.
- **identity**: the daemon has a workspace identity (`hello.identity`).
- **generations**: configuration generations are wired, which is also what `config.apply`
  needs.
- **operator**: token, identity and the operator projection sources, which `orrery serve`
  supplies.
- **flag**: an incubating or experimental feature flag (`project-memory`, `coordinator`, `remote-files`, `tailnet-hosts`)
  is on. With it off the method is not installed.

| Methods | Operation grant | Installed when |
| --- | --- | --- |
| `hello` | any authenticated principal | always |
| `runs.list`, `runs.get`, `runs.events`, `inputs.list`, `claims.list`, `search`, `runs.recovery`, `runs.dryRunReport` | `runs.read` | store |
| `artifacts.list`, `artifacts.get` | `artifacts.read` | store |
| `files.stat`, `files.read` | `artifacts.read`; for a `workspace` ref `runs.read` and `files.read` | store, or the run's workspace; flag `remote-files` |
| `files.list` | `artifacts.read`; files of the run's workspace only with `runs.read` and `files.read` | store, and the run's workspace; flag `remote-files` |
| `workflows.list`, `workflows.get` | `workflows.read` | store |
| `workflows.validateInputs` | `runs.start` | a workflow-input model; `orrery serve` always has one. `OPERATIONS` still marks it `reserved`; nothing reads that mark, and the method is served |
| `config.get` | `config.read` | a configuration model |
| `plans.list`, `plan.get`, `items.list`, `schedule.get`, `schedule.explain`, `dependencies.list`, `risks.list`, `decisions.list`, `journal.list` | `plan.read` | the read model has a plan |
| `subscribe`, `unsubscribe` | any authenticated principal | an engine feed; answered on the socket only |
| `agents.list`, `agents.detect` | `agents.read` | an agent registry |
| `agents.ping` | `agents.ping` | an agent registry |
| `maintenance` | `daemon.maintenance` | always |
| `maintenance.runtime` | `daemon.maintenance` | writable, token, identity, a completely bound execution runtime |
| `inputs.answer` | `inputs.answer`; `always` also needs `permissions.grant` | writable |
| `runs.resume`, `runs.cancel`, `runs.reviewEffect`, `runs.restoreFiles`, `runs.controlSession` | `runs.control` | writable |
| `runs.liveSession` | `runs.read` | writable |
| `runs.start` | `runs.start` | writable |
| `claims.release` | `claims.release` | writable |
| `dependencies.waive`, `decisions.decide`, `decisions.reopen`, `risks.update` | `plan.write` | writable, with a plan |
| `config.set` | `config.write` and `config.read` | writable, a configuration model |
| `permissions.saveJudgedRule` | `permissions.grant`, `config.write` and `config.read` | writable, a configuration model |
| `config.apply` | `config.write` | writable, generations |
| `requests.submit`, `requests.reconcile`, `requests.admission`, `requests.admissions` | `plan.write` and `runs.start` | writable, token, the Request submission service |
| `runs.admit`, `admissions.get`, `admissions.find`, `admissions.fence`, `admissions.reconcile` | `runs.start` | writable, token, the admission retry service |
| `runs.recover` | `runs.start` | writable, token, the admission retry service with checkpoint admission |
| `continuations.get` | `runs.read` | token, the continuation service |
| `runs.continue`, `continuations.reconcile` | `runs.control`; a decision also needs `inputs.answer` | writable, token, the continuation service |
| `inputs.revisionPending` | `runs.read` | writable, token, identity, the revision services |
| `inputs.revise`, `inputs.replaceRevision` | `inputs.answer` and `runs.control` | writable, token, identity, the revision services |
| `templates.get`, `templates.history`, `templates.validate`, `templates.preview` | `config.read` | generations, identity |
| `templates.create`, `templates.variant`, `templates.save`, `templates.publish`, `templates.delete`, `templates.rename` | `config.write` and `config.read` | writable, generations, identity |
| `workflowDrafts.get`, `workflowDrafts.listNew` | `config.read` | generations, identity |
| `workflowDrafts.create`, `workflowDrafts.open`, `workflowDrafts.apply`, `workflowDrafts.undo`, `workflowDrafts.redo`, `workflowDrafts.review`, `workflowDrafts.publish`, `workflowDrafts.discard`, `workflowDrafts.deleteWorkflow`, `workflowDrafts.renameWorkflow` | `config.write` and `config.read` | writable, generations, identity |
| `workflowDrafts.dryRun` | `config.write`, `config.read` and `runs.start` | writable, generations, identity |
| `secrets.list`, `secrets.check` | `secrets.read` | a secrets source; `orrery serve` always has one |
| `judge.status` | `config.read` | a judge status source; `orrery serve` always has one |
| `remotes.list`, `remotes.binding` | `config.read` | a remotes source, which `orrery serve` supplies only when writable |
| `remotes.tailnetBinding` | `config.read` | a remotes source, flag `tailnet-hosts` |
| `remotes.enroll` | `config.write` and `config.read` | a remotes source, which `orrery serve` supplies only when writable |
| `memory.list`, `memory.get`, `memory.digest`, `memory.history` | `memory.read` | a memory source, which `orrery serve` builds only with flag `project-memory` |
| `devices.pairBegin`, `devices.pairConfirm`, `devices.list`, `devices.rename`, `devices.revoke`, `devices.setPolicy`, `devices.setMode` | `devices.manage` | a devices source, which `orrery serve` builds only with flag `mobile-companion` on a token daemon |
| `devices.pairClaim`, `devices.pairStatus` | the mobile grant `mobile.pair`, which only a device's pairing credential holds | a devices source (flag `mobile-companion`) |
| `mobile.session`, `mobile.runs`, `mobile.run`, `mobile.attention`, `mobile.artifact` | the mobile grant `mobile.read`, which only an enrolled device's credential holds | a devices source (flag `mobile-companion`) and the operator read sources with a lease store |
| `mobile.fileStat`, `mobile.filePiece` | the mobile grant `mobile.read`; bytes also need the enrollment's `artifactBodies` policy | as the mobile reads, with flag `remote-files` as well |
| `hooks.list`, `hooks.get` | `config.read` | a hooks source, which `orrery serve` builds only with flag `hooks`; reads, so also on `--read-only` |
| `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin`, `memory.forget`, `memory.accept`, `memory.reject`, `memory.undo`, `memory.declinePin` | `memory.write` | writable, a memory source (flag `project-memory`) |
| `peers.participants.list`, `peers.messages.list`, `peers.messages.get` | `runs.read` | a peer source, flag `peer-collaboration`; `runId` names any run of the scope, access is its root run's |
| `peers.messages.cancel` | `runs.control` | as the reads; cancels as an operator every delivery not yet received, audited; `PEER_STATE` when none is (2.101) |
| `peers.bridge.participants`, `peers.bridge.mirror`, `peers.bridge.closeMirror`, `peers.bridge.claim`, `peers.bridge.confirm`, `peers.bridge.release`, `peers.bridge.send`, `peers.bridge.counterparts` | `runs.control` | a peer source, control, flag `peer-collaboration`; the delegated run's scope on the remote, for the parent's delegation bridge; the caller acts only as one of its mirrors (2.102) |
| `peers.steer` | `runs.control` | a peer source and control, flag `peer-collaboration`; a step this daemon drives whose node opted in to steering, audited (2.103) |
| `coordinator.threads.list`, `coordinator.threads.get`, `coordinator.tools.list`, `coordinator.actions.list` | `coordinator.use` | a coordinator source, which `orrery serve` builds only with flag `coordinator` |
| `coordinator.threads.open`, `coordinator.threads.close`, `coordinator.send`, `coordinator.cancelTurn`, `coordinator.stop`, `coordinator.tools.call` | `coordinator.use` | writable, a coordinator source (flag `coordinator`) |
| `coordinator.actions.decide` | `coordinator.use`, and the permission of the method the action calls, held at the decision and again at the call | writable, the coordinator service (flag `coordinator`) |
| `triggers.list`, `triggers.get` | `triggers.read` | a triggers source (flag `feedback-triggers`), which `orrery serve` supplies with the flag on |
| `intake.list`, `intake.get` | `triggers.read` (`intake.get` with `payload` also `artifacts.read`) | an intake source (flag `feedback-triggers`), which `orrery serve` supplies with the flag on |
| `triggers.setEnabled` | `triggers.manage` | writable, a triggers control source (flag `feedback-triggers`), which `orrery serve` supplies with the flag on |
| `triggers.settleEffect` | `triggers.manage` | as `triggers.setEnabled`, on a daemon that runs the triggers (2.180) |
| `evals.suites.list`, `evals.experiments.list`, `evals.experiments.get`, `evals.trials.list` | `runs.read` | an evals source, flag `evals` |
| `evals.plan`, `evals.start`, `evals.regrade` | `runs.start`, and a person | writable, an evals source, flag `evals` |
| `evals.cancel` | `runs.control`, and a person | writable, an evals source, flag `evals` |
| `evals.suites.get`, `evals.suites.choices`, `evals.suites.check`, `evals.suites.save` | `config.write` and `config.read`, and a person | writable, a configuration directory, flag `evals` |
| `evals.cases.fromRun` | `runs.read` and `artifacts.read`, and a person | writable, a configuration directory, flag `evals` |
| `ui.catalog`, `ui.views.validate` | `ui.read` | store, flag `agent-ui` |
| `ui.views.list`, `ui.views.get` | `ui.read` | store, token, flag `agent-ui` |
| `ui.data.query` | `ui.data.read` | store, token, flag `agent-ui` |
| `ui.feedback.list` | `ui.read` | store, token, flag `agent-ui` |
| `ui.views.save` | `ui.propose` | writable, store, token, flag `agent-ui` |
| `ui.views.activate`, `ui.views.pin`, `ui.views.unpin`, `ui.views.rename`, `ui.views.delete`, `ui.feedback.add`, `ui.feedback.resolve` | `ui.manage` | writable, store, token, flag `agent-ui` |
| `operator.discover` | any authenticated principal | operator, or a host-resource source alone |
| `operator.page` | any authenticated principal; each collection checks its own grant | operator |
| `operator.config` | `config.read` | operator, a configuration status source |
| `operator.preflight` | `runs.start` | operator, generations |
| `operator.artifact` | `artifacts.read` and `runs.read` | operator, an artifact source |
| `operator.hostResources` | `host.telemetry.read` | token, identity, a host-resource source; token-mode `orrery serve` supplies one |
| `dashboard.session`, `dashboard.overview` | any authenticated principal; each section checks its own grant | flag `daemon-dashboard`, token, identity |
| `dashboard.runs`, `dashboard.run`, `dashboard.attention`, `dashboard.agents` | any authenticated principal; each part checks its own grant | flag `daemon-dashboard`, token, identity |
| `dashboard.files` | any authenticated principal; its part checks `artifacts.read` | flags `daemon-dashboard` and `remote-files`, token, identity |
| `operator.submitRequest` | `runs.start` and `plan.write` | operator, writable, the Request submission and admission retry services |
| `operator.admitRun`, `operator.admission`, `operator.reconcileAdmission` | `runs.start` | operator, writable, the admission retry service |
| `operator.cancel` | `runs.control` | operator, writable |
| `operator.answer` | `inputs.answer` | operator, writable, store |
| `operator.continuation` | `runs.read` | operator, the continuation service |
| `operator.continueRun`, `operator.reconcileContinuation` | `runs.control` | operator, writable, the continuation service |
| `operator.revise` | `inputs.answer` and `runs.control` | operator, writable, the revision services |
| `operator.liveSession` | `runs.read` | operator, writable, the `coordinator` flag |
| `operator.controlSession` | `runs.control` and `runs.read` | operator, writable, the `coordinator` flag |
| `scopedPermissions.review` | `permissions.grant` and `inputs.answer` | never by `methodsFor`; see below |
| `scopedPermissions.choose`, `scopedPermissions.cancel` | `inputs.answer` | never by `methodsFor`; see below |
| `scopedPermissions.inspect` | `permissions.grant` | never by `methodsFor`; see below |

`requests.*` and `inputs.revise` / `inputs.replaceRevision` list one grant in `OPERATIONS`
and the guard adds the second (`runs.start`, `runs.control`) before anything else is
checked. `operator.artifact` is listed under `artifacts.read`; discovery also requires
`runs.read`, and without it the artifact answers `ARTIFACT_MISSING`.

The four `scopedPermissions.*` methods have grants in `OPERATIONS` but no production
bootstrap installs them: [`scopedPermissionMethods`](../daemon/src/scoped-permission-bridge.ts)
is an owner-local test and integration seam that `methodsFor` never adds. Neither `hello.methods`
nor `operator.discover` lists them.

### Capabilities

`hello.capabilities` is coarse: a capability names a family, not every operation in it.
The enum (`DAEMON_CAPABILITIES`, [handshake](src/handshake.ts)) has 32 values. `hello`
advertises each one under the condition in the middle column, and shows it only to a
caller holding the grant in the last.

| Capability | Advertised when | Shown to a caller holding |
| --- | --- | --- |
| `runs.read` | the embedder lists it; `orrery serve` always does | `runs.read` |
| `runs.subscribe` | the embedder lists it; `orrery serve` always does | `runs.read` |
| `runs.control` | writable | any of `runs.control`, `runs.start`, `inputs.answer`, `claims.release` |
| `plan.read` | the read model has a plan | `plan.read` |
| `plan.write` | writable, with a plan | `plan.write` |
| `workflows.validateInputs` | its method is installed | `runs.start` |
| `inputs.live` | the control model has live input (writable token `orrery serve`) | `inputs.answer` |
| `runs.admit`, `admissions.get`, `admissions.reconcile` | the three methods are installed | `runs.start` |
| `runs.continue`, `continuations.reconcile` | their methods are installed | `runs.control` |
| `continuations.get` | its method is installed | `runs.read` |
| `inputs.revisionPending` | its method is installed | `runs.read` |
| `inputs.revise`, `inputs.replaceRevision` | their methods are installed | `inputs.answer` and `runs.control` |
| `operator.discover` | its method is installed | any of `host.telemetry.read`, `runs.read`, `artifacts.read`, `workflows.read`, `runs.start`, `config.read`, `plan.read` |
| `operator.page` | its method is installed | any of `runs.read`, `artifacts.read`, `workflows.read`, `config.read`, `plan.read` |
| `operator.config`, `operator.preflight`, `operator.artifact`, `operator.hostResources` | its method is installed | the method's grants, as the inventory gives them |
| `operator.submitRequest`, `operator.admitRun`, `operator.admission`, `operator.reconcileAdmission`, `operator.cancel`, `operator.answer`, `operator.continueRun`, `operator.continuation`, `operator.reconcileContinuation`, `operator.revise` | its method is installed | the method's grants, as the inventory gives them |

There is no capability for any other method: not for the read methods beyond `runs.read`,
`config.*`, `templates.*`, `workflowDrafts.*`, `requests.*`, the agent, secret, judge,
remote and memory methods, `admissions.find` / `admissions.fence`, recovery, live sessions or
`maintenance*`. Ask `hello.methods`.

## Methods

### `hello` — every connection opens with it

```ts
params: { client: string; protocol: { major, minor }; fallback?: { major, minor } }
result: { protocol, orreryVersion, storeDir?, processId?, identity?: { workspaceId; instanceId };
          capabilities: DaemonCapability[]; methods?: string[];
          sessionSlots?; deployment?; admitFields?: string[]; fileFields?: string[];
          hostReadingMethods?: string[]; hookFields?: string[]; store? }
```

The optional result fields came with later minors: `sessionSlots` (2.1, #873) is the
daemon-wide agent session cap, sessions open and steps queued, present when the daemon serves
the agent methods; `deployment` (2.2, #879) names the managed server updater that launched
the daemon, for a caller holding `config.read`; `admitFields` (2.6, #883) lists the optional
`runs.admit` fields the daemon takes, present when it serves `runs.admit`; `store` (2.7,
#339) is the store's metadata backend and whether the app may switch it;
`fileFields` (2.199, #2545) lists the optional `files.stat` parameters the daemon takes, present when
it serves that method;
`hostReadingMethods` (2.200, #1819) lists which of `operator.hostResources` and
`dashboard.overview` take the optional `protocol`, for a caller that may call them;
`hookFields` (2.201, #2073) lists the optional `hooks.test` and `hooks.deliveries.list`
parameters it takes, present when it serves hooks.

**The 2.76 rename bridge.** A 2.76 daemon sends `orreryVersion` under its name from before
the rename as well ([`legacy-wire.ts`](src/legacy-wire.ts)), and a reader takes either name.
The daemon also accepts the socket subprotocol and bearer prefix under their names from
before the rename. Dropping the old names is a major, so they stay until the next one.

`capabilities` is coarse; `methods` is the installed method set available to this
authenticated principal. Protocol 2.0 includes conditional operator/admission/revision
families beyond the original read/control/plan/agent groups. A schema/export alone
does not install a service. The [method inventory](#method-inventory) and
[capability table](#capabilities) list them; consult [handshake schemas](src/handshake.ts)
and current [operation authorization](../daemon/src/auth/operations.ts) for the source.
Resource scope is still checked on every call.

**A version the daemon cannot serve is `NOT_SUPPORTED`.** The daemon accepts a `hello` when
`isCompatible(client, daemon)` holds: the majors match and the daemon's minor is at least
the client's. Since 2.1 a client may also offer `fallback`, the previous major it can still
speak, which must be exactly one major below `protocol`. The daemon's `hello` handler in
[`methods.ts`](../daemon/src/methods.ts) calls `negotiateProtocol`, which answers in the
highest version both sides share: the daemon's own, or `PREVIOUS_PROTOCOL` while a
compatibility window is open. `PREVIOUS_PROTOCOL` is `undefined` for 2.x, so today only the
current major is served; 3.0 is the first major meant to ship with a window
([Updating](../../docs/UPDATING.md#protocol-compatibility-window)). Otherwise the daemon
refuses with `NOT_SUPPORTED`, a message such as `client speaks protocol 1.10, daemon speaks
2.89`, and `details: { client, fallback?, daemon, previous? }`, each `{ major, minor }`. It
never answers `PROTOCOL_VERSION`, which is a client-side code (see [Transport](#transport)).

**`methods` is the check that matters, not `capabilities`.** `orrery serve --read-only` leaves
the control methods out of the dispatch table *and* out of `methods`, and drops
`runs.control` from `capabilities`. For a caller holding the relevant operation grant,
an omitted control method answers `PROTOCOL_METHOD`. A caller lacking the known
operation's grant can receive `AUTH_FORBIDDEN` first: the
operation guard (`Authorizer.checkOperation` in [`guard.ts`](../daemon/src/auth/guard.ts))
runs before the method lookup in `dispatch` ([`server.ts`](../daemon/src/server.ts)). Discovery lets a client
hide an unavailable action; it does not bypass authorization.

> **A lease and caller authority are separate.** Default `orrery serve` authenticates
> bearer credentials and enforces operation/resource authority. Explicit
> loopback-unauthenticated compatibility is the older local-trust mode; it is not the
> default. The per-run lease prevents competing execution writers and does not replace
> authentication. ADR 0008's original no-auth context is historical.

### `runs.list` — the run list

```ts
params: { status?: DisplayStatus[]; requestId?; workItemId?; parentRunId?; roots?: boolean;
          outcome?: RunOutcome[]; workflowId?; workflowVersion?; createdFrom?; createdTo?;
          operations?: boolean; runIds?: string[];                          // 2.3
          cursor?;                                                          // 2.8
          dryRuns?: "exclude" | "include" | "only";                         // 2.9
          evalTrials?: "exclude" | "include" | "only";                      // 2.173
          limit = 100; offset = 0 }                                         // limit at most 500
result: { runs: RunSummaryView[]; total: number; nextCursor?; asOf }
```

Newest first. `RunSummaryView`: `id`, `name`, `workflowId`, `workflowVersion`,
`workflowPinned?` (`runs.get` only), `status`, `outcome?`, `waitingOn?` / `waitingDetail?` /
`waitingSince?`, `createdAt`, `startedAt?`, `finishedAt?`, `durationMs?`, `parentRunId?`,
`parentStepRunId?`, `requestId?`, `workItem?`, `agentId?`, `error?`, and from later minors
`operations?` (2.3), `checkpoint?` (2.5), `origin?` (2.6), `dryRun?` (2.9), `evalTrial?` (2.173),
`oneOff?` / `turnLimit?` (2.179), and
`startedBy?` / `cancelledBy?` (2.14): the verified principal, as `{ principalId }`, that
started or cancelled the run, from its log. Each is absent when nobody authenticated did it,
never guessed, and is a principal id, never a credential.

**The 2.3 filters** (#340) keep only finished runs with one of the `outcome`s, runs of a
`workflowId` (and `workflowVersion`), runs created in `[createdFrom, createdTo)` (ISO 8601
with an offset), or the named `runIds` (at most 500; ids that match nothing are absent).
`operations: true` adds the operations facets to each row, all but `usage` (2.165), which only
`runs.get` answers. A 2.2 daemon ignores these and
answers the unfiltered page, so a client checks the daemon's version before it trusts one.

**`cursor` (2.8)** continues after a row: the previous page's `nextCursor`, or
`runsListCursor(row)` of the last row held. It names a place in the order (creation time,
then id) rather than a count, so runs created meanwhile do not shift the next page. `offset`
still applies after it, and `total` stays the whole filter's count. A 2.7 daemon drops it and
answers the first page again, so page a 2.7 daemon by `offset`.

**Dry runs are left out (2.9, #183)** unless asked for with `dryRuns`, or the call names its
runs (`runIds`) or a parent (`parentRunId`), where the default is `include`.

**Eval trials are left out the same way (2.173, #2465)**, with `evalTrials`. A trial is a real run
that an experiment started; `evalTrial` on its row says which experiment, trial, case, variant and
repeat it is, and every run below it carries the same. Only the daemon sets it: `runs.start` and
`runs.admit` refuse a caller's own. A store-wide `search` or `artifacts.list` leaves trials out
too, and naming the run reads it.

`name` is the work item's title, else the request's title, else the workflow id — never an
id alone when something better exists, and never invented.

### `runs.get` — one run's tree

```ts
params: { runId }
result: { run: RunSummaryView; workspace; vars; steps: StepView[]; traversal?: RunTraversalView[];
          artifacts: ArtifactView[]; lastSeq; asOf;
          admissionExecution?: { state: "pending" | "started" | "uncertain";
                                 reason?: "legacy-evidence" | "evidence-unavailable" };
          continuation?: { expectedBoundary };
          provenance?: RunProvenance }
```

`run.workflowPinned` is set here and never on `runs.list`: true when a version of the
run's workflow is on disk and it is not the run's recorded `workflowVersion`, so the run
runs, and resumes, on the stored definition it started with (#179). False when the
workflow is not registered at all.

Three optional fields carry what a token-mode daemon knows beyond the log. Each is absent
when there is nothing to say, and none is authority for anything:

- **`admissionExecution`** is evidence about a durably admitted run's first execution:
  `pending` before it starts, `started` once it has, and `uncertain` with a `reason` when the
  evidence is legacy or unreadable. It never promises that something is attached now. It is
  absent for a run started any other way, and rechecks `runs.read` and the run before and
  after it reads.
- **`continuation.expectedBoundary`** is the opaque, server-issued guard
  [`runs.continue`](#runscontinue--continuationsget--continuationsreconcile--durable-continuation)
  takes. It is issued only for a durable boundary continuation supports, and only when
  continuation is wired.
- **`provenance`** is the safe launch explanation recorded when the run was created:
  `configGeneration`, the workflow's `{ id, version, revision }`, the `inputs` by name and
  source (`caller` or `workflow`) with every value `[REDACTED]`, the per-node `selections`
  (agent, host, model and template, each with the source that chose it), and the
  `templatePack` and `itemWorkflow` defaults. It holds no executable snapshot, secret value
  or artifact reference.

`steps` is every step run in scheduling order — one entry per *attempt*, so a retried node
appears more than once with ascending `attempt`; a tree groups by `nodeId` (and `iteration`,
inside a loop). Each `StepView` carries `status`, `waitingOn?`, its timestamps and
`durationMs?`, `agentId?` / `agentSessionId?`, `model?`, `inputArtifactIds` / `outputArtifactIds`,
`choice?`, `message?`, `error?`, its `children` (`ChildRunView`: `runId`, `name`, `status`,
`branch?`, `workItemId?`, `resumed?`) and its `skippedBranches` — the fan-out branches that
never became child runs, so the whole fan-out is shown and not just the part that ran.

`traversal` (protocol **1.7**, #174) is the same visits in node order, shaped for the
workflow viewer's overlay: `nodeId`, `stepRunId`, `attempt`, `status`, `startedAt?`,
`endedAt?`, `viaEdge?` and `childRunIds?`. It exists beside `steps` for `viaEdge` — which
edge of the *definition* the run arrived on, which no step run records and which a client
could recover only by holding the workflow and the run side by side. Where the pair
(previous node, this node) is not an edge there is none to name: a retry of the same node, a
run resumed mid-graph, a workflow this daemon no longer has. The field is then absent rather
than guessed. It is optional on the wire, so a 1.6 daemon simply does not send it.

`RUN_NOT_FOUND` when the store has no log for `runId`.

### `workflows.list` / `workflows.get` — the workflow files as a graph

```ts
params: {}
result: { workflows: WorkflowSummaryView[]; asOf }

params: { id; version? }
result: { workflow: WorkflowView; asOf }
```

Reads, added in **1.7** for the workflow viewer (#177). `WorkflowSummaryView` is `id`,
`name`, `version`, `description?`, `nodeCount`, `edgeCount`, `start`. There is deliberately
no "shipped or user-defined" flag: a daemon loads every workflow from one glob into one
registry and does not keep the path, so the distinction is not one it can make.

`WorkflowView` is `id`, `name`, `version`, `description?`, `start`, `inputs?`, `vars?`,
`nodes`, `edges`, `versions?`, `pinned?`. A `WorkflowNodeView` carries `id`, `type`, `name?`,
`description?`, `maxAttempts?` and **`fields`** — the per-type configuration flattened for
display (an agent's `role` / `agentId` and `template`, a decision's `source`, a gate's
`options`, a loop's bounds, a subworkflow's target), never the `NodeDef` whole. An unknown or
`custom:<name>` type passes everything but the base fields through, so a plugin's node draws
as a generic node rather than as nothing. Edges are `from`, `to`, `when?`, `label?`.

**Nested graphs are inline and addressable.** A `loop` body, a `forEach` body and each named
`parallel` branch arrives as a nested `WorkflowView` under its node, with the id the engine
runs it under — `parent::node`, or `parent::node::branch` (`INLINE_WORKFLOW_SEPARATOR`). So a
viewer may draw the graph it was given or fetch the same one again by id when a collapsed
node is expanded, and both name one thing.

**`versions` combines registered, stored and run-referenced versions.** Since v0.6.0,
`workflows.get({ id, version })` can serve a stored definition; `pinned` is true when a registered definition exists
and has a different version. A recorded version need not still be available: a missing requested version
returns `WORKFLOW_VERSION_NOT_FOUND`. Runs with `workflowStored` prefer the recorded
definition; legacy runs without it retain their current-definition fallback. New launches
reject changed content at an already recorded version, and generation restoration
verifies the exact digest. Bump the workflow version before admitting changed content.
The low-level lookup and protected-generation restoration have distinct missing-data
guards; see [configuration generations](../../docs/configuration-generations.md).

Version labels alone do not establish reproducible external executables, plugin
closures or provider environment; the generation contract states those limits.

`WORKFLOW_NOT_FOUND` for an unknown id, and for a `parent::node` whose node has no nested
graph.

### `runs.events` — the timeline, paged by sequence number

```ts
params: { runId; after?: number; before?: number; types?: string[]; stepRunId?: string;
          limit = 200 }
result: { events: OrreryEvent[]; nextCursor?; prevCursor?; hasMore; lastSeq; asOf }
```

`after` walks forward from a sequence number, `before` takes the `limit` events immediately
preceding one; giving both is an error. Either way the page reads oldest first, so live and
historical rendering are one code path. `types` filters, and an unknown type matches nothing
rather than failing. `lastSeq` is the run's, not the page's.

**`stepRunId` is how a step's output is read.** A step's output *is* the `agent.update`
events it appended, so it is a filter here rather than a method of its own (#158): one
method, one cursor semantics, one thing file mode and a read-only daemon have to support.
The two filters are an AND, and an unknown step run matches nothing rather than failing.
Run-level events (`run.*`, `vars.set`) are about no step and so match no `stepRunId`.

The filters cut the log before it is paged, so `nextCursor` / `prevCursor` are cursors into
the *filtered* sequence while remaining the run's own sequence numbers: paging back from a
page's `prevCursor` lands on the page before it with no gap and no duplicate, however many
other steps' events lie between them. `lastSeq` is the run's high-water mark either way, so
a screen filtered to one step still shows the same cursor as the run around it.

> A client buffering a step's output buffers **events, not lines**: one `agent.update` can
> render many lines, and #158's "last 50,000 lines" is a count of events on this wire. The
> trim boundary a client pages across with `before` is therefore an event boundary, which is
> what makes "load earlier output" exact — a line boundary would not be addressable here.

### `inputs.list` — the attention surface

```ts
params: { runId?; kind?: ("decision" | "permission" | "question")[]; revisionRunIds?: string[];
          evalTrials?: "exclude" | "include" | "only" }                       // 2.173
result: { inputs: OpenInputView[]; waiting: number; pendingRevisions?: PendingRevisionsDiscovery;
          asOf }
```

Longest-waiting first. `runId` scopes to that run *and its descendants*. What an eval trial asks
is neither listed nor counted unless `runId` names the run or `evalTrials` asks for it. Each entry carries
the question, its `options` verbatim, the `context` the asking step attached, where it came
from (`runId`, `runName`, `stepRunId`, `nodeId?`, `workItem?`), `requestedAt` with
`waitingMs`, and the `artifacts` the step had in hand — the design does not let a person
approve something the app could not show them, so those travel with the card.

`waiting` is the one number the title bar shows.

**`options` carries the whole `GateOption` as of protocol 1.4** — `{ id, label, consequence?,
destructive? }`, the model's own shape (`@orrery/core/schemas`). It used to be `string[]`
holding the ids, which let a client answer a gate it could not render: no label, no
consequence clause, and no `destructive` flag, which is a safety property and not a
decoration. `id` is still the selected answer — `inputs.answer` takes an option id, a
label may be reworded between the ask and the answer, and a log written before #220 reads
each bare string as an option that is its own id and label. `input.opened` carries the same
shape. A live permission reply additionally requires the exact current target from
`inputs.list`; a push frame alone does not establish callback availability or identity.

**`agent` says whose turn is being held, as of protocol 1.6** — `{ id, hostId, hostType? }`,
three fields of `AgentView` and not a fourth, because the rest of an agent's state is what
the Agents surface is for. A `permission` ask always has one: it reaches a person through a
live agent session, and "claude-local on build-01 is waiting" is what makes an allow-always
decision one a person can size. A workflow `decision` or `question` has none, and the absence
is the answer rather than a field that failed to load — as is a missing `hostType`, which
means the host is no longer configured. `input.opened` carries it too, for the same reason it
carries the options.

**`live` is a live permission callback's identity** — `{ target, state }`, with `state` one
of `pending`, `accepting`, `expired` or `owner-unavailable`. It is absent on a durable
workflow gate, and an expired ask cannot be answered; see
[`inputs.answer`](#inputsanswer--settle-an-open-gate-or-permission-ask).

**Revision fields (2.0).** A token-mode daemon adds three, each absent where it has nothing
to say, and a legacy read model's rows never carry the first two (the method strips them
before projecting its own):

- **`revisionActionId`** on an input is a restriction only: that declared option cannot be
  chosen with `inputs.answer`, whether or not a revision capability is offered.
- **`revision`** on a durable `decision` input is the `RevisionBoundaryView`
  (`target`, `capability`, `destinationDescription`) when exactly one waiting revision
  boundary matches this input and its `capability.actionId` is one of the options. Its
  `target` is what [`inputs.revise`](#inputsrevise--inputsrevisionpending--inputsreplacerevision--explicit-corrections)
  takes. Only a caller holding `inputs.answer` and `runs.control` as well as `runs.read`
  sees it, and only on a writable daemon with the revision services.
- **`pendingRevisions`** lists the current correction at each revision destination of an
  explicit batch of runs, apart from the open inputs and never counted in `waiting`. It is
  present only with the revision services. The batch is `revisionRunIds`, 1–20 unique
  exact run ids, defaulting to `[runId]` and never to descendants or the whole store.
  Without either, the answer is empty with `incomplete: true, reason: "run-scope-required"`.
  At most 50 items, metadata only (`target`, `expectedRevision`, `state`,
  `unavailableReason?`); correction text needs `inputs.revisionPending`. `incomplete: true`
  with `reason: "limit"` or `"boundary-unavailable"` says it is not the whole answer.

A change in the caller's authority while these are read refuses the whole response rather
than returning part of it.

### `claims.list` — who owns which work item

```ts
params: { runId?; workItemId? }
result: { claims: ClaimView[]; asOf }
```

Oldest first. A claim is `workItemId`, `workItem?`, `branch`, `stepRunId?`, `claimedAt` and
its `owner`: `runId`, `name?`, `status`, `missing` (no log for that run any more, shown as
`stale`), and `releasable` — true when the owning run cannot resume, which is exactly when
`orrery claims release` does not need `--force`.

### `artifacts.list` — the artifact index, filtered

```ts
params: { runId?; name?; kind?; producedByStepRunId?; limit = 200; offset = 0 }
result: { artifacts: ArtifactView[]; total: number; asOf }
```

Metadata only — a version list must not cost the bodies it lists. Grouped by `name`, oldest
version first, because `Artifact.version` is monotonic per (run, name): asking for one
`name` in one `runId` *is* the version list the docked panel steps through with `[` and `]`,
and each entry carries `producedByStepRunId` and `createdAt`, so "which step wrote v3, and
when" needs no second call.

Which steps *consumed* an artifact is not a field here: `runs.get` already gives every
`StepView`'s `inputArtifactIds`, so a client that has the run tree has the consumers, and
listing a gate's artifacts must not ship a run's provenance graph to draw six chips.

### `artifacts.get` — one artifact, with its body

```ts
params: { artifactId? } | { runId; name; version? }, plus maxBytes = 1_000_000
result: { artifact: ArtifactView; text?: string; omitted?: { reason; detail }; asOf }
```

Address it by `artifactId`, or by the (`runId`, `name`, `version?`) triple a deep link
carries (`orrery://artifact/spec.md@v3`); without a `version`, the latest of that name. Giving
both addresses, or neither, is `PROTOCOL_MESSAGE`.

`text` is present exactly when `omitted` is absent. A body is declined rather than served
when the artifact's `mediaType` is not text (`reason: "binary"`) or its `size` is past
`maxBytes` (`reason: "tooLarge"`); `detail` says so in words, because it is what a panel
shows where the body would have been, and the size is on the `ArtifactView` beside it.
Declining is not an error — the panel still shows what the artifact *is*.

`ARTIFACT_MISSING` when the index has no such artifact, and equally when it has one whose
blob is gone.

### `files.stat` / `files.read` — a file's bytes, in pieces

Protocol 2.193 (#2534), only with the incubating flag `remote-files` on.

```ts
FileRef = { kind: "artifact"; artifactId }
        | { kind: "media"; runId; mediaId }                     // 2.194
        | { kind: "workspace"; runId; stepRunId?; path }        // 2.195

"files.stat"  params: { ref; knownHash? }                      // knownHash: 2.199
              result: { file: { ref; name; mediaType; size; contentHash; redacted? } }
                    | { unchanged: true; contentHash }          // only to a call with knownHash
                    | { omitted: { reason: "tooLarge" | "protected" | "gone"; detail } }
"files.read"  params: { ref; contentHash; offset; length }      // length: 1 to 1,048,576
              result: { contentHash; offset; data; size }       // data: base64
```

`artifacts.get` carries text. These carry any file, a picture or a PDF as well as text, over the
same connections. Ask `stat` once, then `read` from offset 0 in pieces until `size` bytes have
arrived, and check the whole against `contentHash`. A piece is shorter than asked only where the
file ends, and an `offset` equal to `size` answers an empty one. After a dropped connection,
go on at the next offset.

- **A file is named by what it is.** Only a `workspace` ref has a path. A kind the daemon does not know
  is refused as invalid params.
- **A file in a run's workspace** (#2539) is named by the run and a path: relative to the folder the run
  works in, or absolute and inside it. `stepRunId` means the folder that step's agent worked in, where
  it had one of its own. A path has 1 to 4096 characters and no control characters. It needs
  `runs.read` and `files.read`. Whatever is not served is `FILE_NOT_FOUND`, without saying why:
  outside the workspace, protected, not an ordinary file, not there, or a run the caller may not see.
  `omitted: gone` means the whole workspace is not there any more. `FILE_CHANGED` from `files.stat`
  means the file is being written: ask again later. `NOT_SUPPORTED` means that the run's host has no
  contained way to read one, whatever the path. A file nobody declared a type for has the one its name
  suggests, and is `text/plain` when it is text. What each host guarantees is in
  [daemon security](../../docs/daemon-security.md#a-file-in-a-runs-workspace).
- **One version.** `contentHash` is the SHA-256 of the bytes as they are sent. When the daemon no
  longer sends that version, `read` is refused with `FILE_CHANGED` and nothing is sent:
  `details.contentHash` is the version there is now, and is absent when the file is not sent at all
  any more. Describe it again and start over; never join pieces of two versions.
- **Asking again** (2.199, #2545). A caller that has a version sends its hash as `knownHash`. While the
  daemon would send that very version, protected values as they are now, the answer is `unchanged` and
  repeats the hash; in any other case it is what it would have been without `knownHash`. For a file in a
  run's workspace that takes no copy while its identity, size and times are what they were. Only a daemon that lists `knownHash`
  in `hello.fileFields` takes it: another refuses the call as invalid.
- **Each piece is a call of its own**, authorized like `artifacts.get`: `artifacts.read` and the
  artifact's run, or the grants of a `workspace` ref. An artifact the caller may not see is
  `ARTIFACT_MISSING`, as one that does not exist.
- **Protected values.** Text is sent with the run's protected values replaced by `[REDACTED]`;
  `redacted: true` says so, and `size` and `contentHash` are of the text after that, not the
  artifact's own. A value protected later changes the version. A file that is not text, or not valid
  UTF-8, and contains one is omitted as `protected`. That is a search for the value's UTF-8 bytes: a
  value that is compressed (as in most PDFs), encrypted, or written in another encoding is not found,
  and a value of only a few bytes is found by chance in almost any file.
- **`mediaType` is checked for the types a client displays:** PNG, JPEG, GIF, WebP, AVIF, MP4, WebM,
  Ogg, MP3, WAV and PDF. One whose first bytes do not match is `application/octet-stream`. This
  reads a signature and does not prove the file is sound. Any other type is what the producer said,
  `image/svg+xml` included, which is text and may hold script: show it only as a picture.
- **`name` is a file name without folders**, control characters or text-direction characters. It is
  still untrusted text.
- **Limits.** A file over 256 MiB is omitted as `tooLarge`, and so is a text that redaction makes
  longer than that. A `length` over 1 MiB and an `offset` past the end are `PROTOCOL_MESSAGE`.

The daemon keeps the files it is sending in memory between two pieces, at most 256 MiB together and
for a minute after the last call, so that it does not read and hash one again for each piece.

### `files.list` — which files a run has

Protocol 2.196 (#2544), only with the incubating flag `remote-files` on.

```ts
"files.list"  params: { runId; stepRunId?; cursor?; limit? }    // limit: 1 to 200, default 100
              result: { entries: { ref: FileRef; name; dir?; mediaType; size?; stepRunId?;
                                   source: "artifact" | "media" | "written" | "changed"; at? }[];
                        nextCursor?; incomplete?; withheld? }
```

Names, never contents: `ref` goes to `files.stat` and `files.read`, which decide again whether the file
is sent. First what the run recorded, newest first: artifacts, each in its latest version, and what
agents returned. Then files in the folder it worked in, by path.

- **`written`** is a file that a file tool of the run reported it wrote. **`changed`** is one that git
  calls changed or untracked, and not ignored, since the commit the run began at; nothing says which
  step did it, so it has no `stepRunId`. A file whose size or time changed counts as changed, without
  a look at what is in it. There is no other source: this does not list the folder.
- **One entry for each file.** One that a step delivered is listed as that and not from its folder.
- **With `stepRunId`**: what that step delivered, returned and wrote, and in a folder it shared with
  the run also what is `changed` there, without the files another step wrote or delivered. An id the run does
  not have answers an empty list.
- **`incomplete`** says in sentences why files may be missing, for all pages so far: no recorded start
  commit (every run that is not in a checkout of its own, `workspace.isolateRoots`), submodules, a
  host that did not answer, or a folder that could not be read. **`withheld`** says that files of the workspace are left out because the
  caller may not read them.
- **Pages.** `nextCursor` is opaque and good for the same run and step until the daemon restarts; any
  other is `PROTOCOL_MESSAGE`, and the client starts again. A file that did not change is on exactly one
  page, whatever came or went meanwhile. A page may have fewer entries than asked for, or none, and not
  be the last: only a missing `nextCursor` says that.
- `name`, `dir` and `incomplete` are text to show. `mediaType` is by the name or the producer's word.

### `config.get` — the workspace's configuration, as two documents

```ts
params: {}
result: { config: ConfigDocumentView; permissions: ConfigDocumentView;
          schema: ConfigFieldDescription[]; effective: { agents: Record<id, EffectiveAgentPolicy> }; asOf }
```

A read, answered by a `--read-only` daemon (#174, #266). **Two** documents, because ADR 0009
moved written permission grants out of the YAML: `config` is `orrery.config.yaml` and
`permissions` is `orrery.permissions.json` beside it. A `ConfigDocumentView` is
`{ document, path, exists, revision, text, parsed? }` — `revision` is the sha256 of the bytes
(`""` when the file is not there), `text` the bytes verbatim, and `parsed` the document as
YAML/JSON read it, *before* schema defaults, which is what a form binds to.

**Editor bytes are unredacted and require `config.read`.** `text` is the file, host entries and command lines included. A form
that edits a file has to show the file, and a redacted text written back would destroy what
it hid. Loopback is the default bind address, not a caller identity. Default token mode
authenticates and authorizes HTTP/WS before projection. Grant raw config reads only to
callers trusted with these bytes, including environment values. The MCP operator's
redacted effective-config projection is a separate contract, not editable raw text.

`schema` describes `OrreryConfigSchema`, walked at runtime rather than written out by hand:
`{ path, type, enum?, required, default?, help? }` per field, with an array's element type
written once as `hosts[]` and a discriminated union flattened — every branch's fields at one
path, the discriminators merged into one `enum`, and a field only some branches have marked
not required. A node the walker cannot describe is `type: "unknown"`, never guessed at.

`effective` is each configured agent's policy **as it is actually evaluated**: the configured
rules first, then the sidecar's, then the built-in defaults (#140), first match wins, each
labelled `source: "config" | "permissions" | "default"` and carrying the sidecar's `addedAt` /
`grantedFor` where it has them. `default` — the fallthrough for a call no rule matched — comes
from configuration alone, because neither the sidecar nor the default layer carries one. It is
computed here so a renderer never re-implements evaluation order (ADR 0009, as corrected by
#140).

### `config.set` — write one of them

```ts
params: { document; expectedRevision; text? | patch?: { path; value? }[]; validateOnly? }
result: { document: ConfigDocumentView; written; validation?: { errors: { path; message }[] }; asOf }
```

A write, so it is in `CONTROL_METHODS` and absent from a `--read-only` daemon;
current operation authority requires `config.write` **and** `config.read`, because every
save or validation receipt carries the unredacted document bytes, even for an empty patch.
Discovery omits it from a caller without both. Exactly one of `text` and `patch` — they
are different promises. `text` replaces the bytes; `patch` edits the parsed YAML *document*
in place, so every comment and every piece of formatting survives. The daemon never
re-serialises the parsed config, which would materialise every schema default into the file
and delete every comment in it. A patch entry with no `value` deletes the key.

`expectedRevision` is the `revision` the edit was made against (`""` asserts the file did not
exist). Anything else is **`CONFIG_STALE`**, with `details: { document, expectedRevision,
actualRevision }` — a refusal rather than a merge, because the daemon cannot know which of two
edits to a field was meant. A schema failure is `CONFIG_INVALID` with `details.errors` keyed
by dotted path (`hosts[1].type`), so a form places each message on the field it belongs to;
`validateOnly` reports the same list instead of throwing and writes nothing.

The sidecar write goes through the writer in `@orrery/agents`, under its `link()` lock and in
its fixed key order, so an operator's save and a run answering "always" both land. It is
therefore *canonicalised* rather than stored verbatim — the one place `text` does not round
trip byte for byte. A `permissions` document carrying a `default` is refused: answering one
prompt must not change the answer to every other one (ADR 0009).

**Saving and activation are separate.** `config.set` saves; guarded `config.apply`
validates/activates supported settings and assets for new admissions. Bootstrap settings
require restart; existing work restores captured generation material. Permission sidecars
are loaded on every permission ask, independently of apply. See
[generations](../../docs/configuration-generations.md) for result states, mandatory
revision/generation guards and restoration limits. Live permission continuity has its
separate owner/session/turn/lease lifetime ([live input](../../docs/live-input-continuity.md)).
`config.set` takes no run lease and appends no run event. App appearance preferences
have their own app-owned lifetime.

## The plan methods

Nine reads under `plan.read` (#169). They project `PlanService`, and every one of them takes
an explicit `planId`: a daemon serves a store rather than a person, so it has no default plan
and `plans.list` is how a client finds one.

**Nothing here carries a date estimate** (#169). `criticalPathLength` is in the plan's own
estimate units and is not a duration; `dueBy` on a decision is something a person wrote down.

### `plans.list` / `plan.get` — the plan, and what is in it

```ts
params: {} | { planId }
result: { plans: PlanView[]; asOf } | { plan: PlanView; asOf }
```

A `PlanView` is `id`, `key`, `title`, `description`, `status`, `requestIds`, `counts` (one
number per classification, and every item is in exactly one), `riskMatrix`, `policy`
(`strategy`, `concurrency`, `riskAppetite`) and the timestamps. Deliberately *not* the
snapshot: items, dependencies, risks, decisions and the journal are five calls of their own.

### `items.list` — the schedule table

```ts
params: { planId; status?; classification?; requestId?; text?; limit = 200; offset = 0 }
result: { items: PlanItemView[]; total: number; asOf }
```

In schedule order — ready first and best first, then running, waiting, held, unschedulable
and the settled ones — so a client that renders the rows as given is showing the order a
dispatcher would take. `total` counts the filter, not the page.

A `PlanItemView` is the `WorkItemView` (`id`, `slug`, `title`, `status`) plus `requestId`,
`kind`, `priorityBand`, and the four things only the scheduler knows: `classification`
(`ready | running | waiting | held | unschedulable | done | failed`), `priority`
(`score` and the `reasons` behind it), `risk` (the open risks that name this item, scored and
levelled) and `claim` (the run holding it, if one does). A *cancelled* item reports `failed`
here; its own `status` still says `cancelled`.

### `schedule.get` / `schedule.explain` — what may run, and why

```ts
params: { planId } | { planId; workItemId }
result: { schedule: ScheduleView; asOf } | { lines: string[]; asOf }
```

`ScheduleView` is `core`'s `CompactSchedule` with the work-item id added to every bucket
entry: `ready` with scores and reasons, `waiting` with one line per unmet dependency, `held`
with the level and the reason, `unschedulable`, `waves`, `criticalPath`, `cycles`, the risk
summary and the open decisions.

`schedule.explain` returns the lines `orrery plan explain <slug>` prints, in the same order and
word for word — `core`'s `explainWorkItem`, then one line per dependency and one per risk that
names the item. They are strings on purpose: giving a client the parts to re-sentence would
let the popover and the terminal disagree about why an item is blocked, which is the one thing
this method exists to prevent. `workItemId` takes an id or a slug.

### `dependencies.list` / `risks.list` / `decisions.list`

```ts
params: { planId; workItemId?; status? }
result: { dependencies: DependencyView[]; asOf }
params: { planId; status?; workItemId? }
result: { risks: RiskView[]; matrix; appetite; asOf }
params: { planId; status? }
result: { decisions: DecisionView[]; asOf }
```

A `DependencyView` carries both the stored `status` and the scheduler's live `evaluation`
(`state` and a one-line `detail`), and they can differ: `status` is what was last written,
`evaluation` is what the plan says now. Its `target` is resolved for display — a work item
with its slug and any `stage`, a decision with its key, or an external key.

`risks.list` answers highest score first, with the plan's `matrix` and its `appetite` beside
the rows, because a level means nothing without the grid it was scored on. `decisions.list`
carries the criteria, the options, the matrix `result` and `blocks` — the work items the
decision gates, which are the dependencies targeting it, resolved; a `Decision` keeps no copy.

### `journal.list` — the audit trail, paged

```ts
params: { planId; after?; before?; types?; limit = 200 }
result: { entries: PlanJournalEntryView[]; nextCursor?; prevCursor?; hasMore; lastSeq; asOf }
```

Exactly `runs.events`'s cursor semantics over the plan journal's per-plan sequence: `after`
walks forward, `before` walks back to the `limit` entries immediately preceding one, both
read oldest first, and giving both is an error. An entry carries its `payload` as the journal
recorded it plus `summary`, the one-line rendering `orrery plan journal` prints.

## The push channel

### `subscribe` / `unsubscribe` — socket only

```ts
params: { runId?; methods?: NotificationMethod[]; since? }
result: { subscriptionId; replayed }

params: { subscriptionId }
result: { stopped }
```

`runId` absent means every authorized run in the store. `methods` absent or empty
means every notification method `subscribe` produces, subject to current per-notification
authority: nineteen of the twenty, all but `dashboard.invalidated`, which only `dashboard.watch` sends.
`since` is a resume cursor and **requires `runId`** — see below. `stopped: false` means the
id was not live; unsubscribing twice is not an error, and closing the socket ends every
subscription on it.

Over `/rpc` these answer `NOT_SUPPORTED` — there is nowhere to push to. When the
subscription source is installed, they join the method table; authenticated discovery
and each call still apply current authority. The coarse capability is `runs.subscribe`.

### The twenty-one notifications

Six are derived from a run log. Each carries `subscriptionId` (one connection may hold several),
`runId`, `seq` — the sequence number, within that run, of the event behind it, and therefore
**the cursor** — and `at`, the event's own timestamp rather than the moment the frame was
sent. The seventh run-scoped method, `input.invalidated`, is ephemeral: it carries
`runId` but no `seq`, is never replayed and never advances a run cursor. The other
ten are not about a run and carry no `runId`: `agent.changed`,
`workflows.changed` and `config.changed` are about the process and about the workspace's
files and have no cursor at all, `plan.changed` is about a plan and carries the *plan
journal's* sequence number, which is not something `subscribe({ since })` takes,
`memory.changed` is about project memory and is sent only with that feature on,
`coordinator.changed` and `coordinator.update` are about the caller's own coordinator threads
and are sent only with the coordinator on, `triggers.changed` is about feedback triggers
and is sent only with that feature on, `dashboard.signin.changed` is about browsers waiting to
sign in to the daemon dashboard and is sent only with that feature on, `hooks.changed` (2.130)
is about the daemon's hooks and is sent only with the `hooks` flag on, `evals.changed` (2.176)
is about one experiment and is sent only with the `evals` flag on, and `ui.changed` (2.141)
is about one of the subscriber's own agent-designed views and is sent only with the `agent-ui`
flag on. `peers.changed` (2.100, behind `peer-collaboration`)
names a run but carries no `seq`: its `mailboxSeq` is the mailbox journal's, not a run cursor.
Each has its own section below. The twentieth, `dashboard.invalidated` (2.94), is never produced
by `subscribe`: only `dashboard.watch` sends it, with the `daemon-dashboard` flag on (see the
dashboard reads below).

- **`run.changed`** — `status`, the `run.*` `event`, and `outcome?` / `reason?` / `error?`.
- **`step.changed`** — `stepRunId`, `status`, `event`, plus `nodeId`/`nodeType`/`attempt` on
  the `step.scheduled` that introduces the step, `waitingOn?` on `step.waiting`, and
  `willRetry?` / `error?` on `step.failed`.
- **`agent.update`** — `stepRunId`, `sessionId`, `fromSeq`, and a non-empty `updates`. Batched.
- **`input.opened`** — `stepRunId`, `requestId`, `kind`, `question`, `options` (whole
  `GateOption`s since 1.4) and `agent?` (since 1.6). The agent comes off the event rather than
  out of a read, which is what keeps this fold a pure function of one event; `hostType` is
  therefore only on `inputs.list`, where the registry can be asked.
- **`input.answered`** — `stepRunId`, `requestId`, `answer`.
- **`input.invalidated`** — `subscriptionId`, `runId`, exact live `target` and `at`;
  owner-local live callback invalidation. Re-read `inputs.list`
  for current availability. Losing the callback/lease does not fabricate a run event.
- **`event.appended`** — the raw `OrreryEvent`, for a timeline that renders events rather than
  state. **Excludes `agent.update` events**, which arrive coalesced instead, so agent output
  is never shipped twice.
- **`agent.changed`** — `at` and the whole `AgentView`. No `runId`, no `seq`, no replay.

A folded notification is sent *before* the `event.appended` for the same event, so a client
watching only the folded stream is never behind one watching both.

`run.changed` and `step.changed` are derived from the transition alone — no store read per
event, no lease check — so **they never carry `stale`**. A lapsed lease is the *absence* of
events, which no stream can announce; a client that cares re-reads `runs.list`.

`parseNotification(message)` validates an envelope into the `DaemonNotification` union, so
`switch (n.method)` narrows `n.params`. It returns `undefined` for a method this build does
not know — a newer daemon's — because dropping it is the compatible thing to do.

### Resuming

Sequence numbers for log-derived run notifications are per-run and gap-free, which
is what makes the cursor work. Keep the highest `seq` for that run; on reconnect send
`subscribe({ runId, since: seq })`; the daemon replays
`since + 1` onwards and then the live stream takes over, with `replayed` saying how many
frames the replay sent. There is no gap and no duplicate: the daemon attaches its listener
**before** reading the log, buffers what arrives during the read, and drops anything at or
below the last replayed sequence number. The persisted run log supplies replay;
ephemeral `input.invalidated` has no replay cursor. Re-read `inputs.list` after reconnect
to obtain current callback identity/availability. See the
[subscription contract](src/subscriptions.ts).

`since` requires `runId` because a store-wide subscription interleaves numbers from
unrelated logs and has no single cursor; it reconnects fresh and the screens behind it
re-read.

### Batching

**At most one `agent.update` per step per 100ms, coalescing the lines.** An agent turn
appends as fast as the agent speaks, and one frame each would make the socket, not the
model, the slow part of watching a run. Coalescing never reorders: a held batch is flushed
before any other notification for the same run and on unsubscribe, so agent output never
lands after the `step.completed` that ended it.

One limit worth knowing: the socket fans out *this process's* event store. A run appended by
a separate CLI process is not pushed and appears on the next read. That is a property of an
in-memory listener list and not of the store — reads have always been current, and are more
so since #196 — so the fix, when it is wanted, is a watcher rather than a lock.

### `agent.changed` — a push that is not about a run

```ts
params: { subscriptionId; at; agent: AgentView }
```

In the union since **1.5**, and the first with neither `runId` nor `seq`. Agent health
lives in the daemon's memory and not in any log: there is no run it belongs to, no sequence
number to resume from, and nothing for a reconnect to replay, because the current answer is
one `agents.list` away. A client that folds a run cursor checks both the matching
`runId` and numeric `seq` on log-derived notifications. Neither `input.invalidated`
nor the plan journal's `plan.changed` sequence advances that cursor.

**1.4 kept it out of the union and 1.5 puts it in (#241).** The exclusion was meant to keep
every cursor fold simple, and it did the opposite: a fold that compared `runId`s was already
true on a store-wide subscription, so the special case existed and was merely unwritten, and
`parseNotification` dropped the method — which meant the daemon was sending a frame no client
could receive. A second parser would also have meant a second route and a second unsubscribe
for one socket. `parseAgentChanged` is gone; `parseNotification` handles it like any other
method, and a build that does not know it still drops it, which is the compatible thing to do.

A daemon sends it only to subscriptions that did **not** scope themselves to a run, and only
on a handshake succeeding or failing — never on `lastSeenAt` moving, which happens with every
batch of agent output and would be exactly the firehose the `agent.update` coalescing exists
to prevent.

### `workflows.changed` — activated asset invalidation

```ts
params: { subscriptionId; id; version; removed?; at }
```

The second push that is not about a run, added in **1.7** (#174). Like `agent.changed` it has
no `runId` and no cursor: a client re-reads `workflows.get`.

Successful configuration activation emits this invalidation for added/changed and
removed workflow IDs (`removed: true` for removal), filtered by current workflow
authority. Re-read the affected snapshot. No notification is emitted for failed apply
or validate-only. There is no filesystem watcher; an explicit activation is the asset
refresh boundary, including template-only changes. That is `config.apply`, or the
activation that `templates.publish` and `workflowDrafts.publish` perform, and all three
announce the same way.

### `config.changed` — the third push that is not about a run

```ts
params: { subscriptionId; document; revision; path; kind?: "saved" | "activated";
          generation?; at }
```

New in **1.7** (#174, #266), and it follows `agent.changed` in every respect: store-wide
subscriptions only, no `runId`, no `seq`, nothing to replay — a client reconnecting re-reads
`config.get`.

Both writers announce. A successful `config.set` sends one, and so does Orrery writing the
sidecar itself when an `inputs.answer` with `always` appends a standing grant, because a
configuration screen that only heard about its own writes would show a policy that stopped
being true the moment a run answered a prompt (ADR 0009: the sidecar is meant to be read).
An `always` that added nothing — the rule was already recorded — sends nothing.
Successful `config.apply` also announces activation with the generation; a client
must compare that state even if the saved revision is unchanged. Validation and
failed apply do not publish activation.

It carries no `text`: a document can be large and the frame goes to every store-wide
subscriber. An equal revision can suppress a duplicate document read for a `kind: "saved"`
echo already reflected in the client's state. It cannot suppress activation handling:
compare the authoritative generation/status, and refresh the held configuration state
when it changes even if the document hash is equal. See the
[activation event](../daemon/src/config-model.ts) and
[generation contract](../../docs/configuration-generations.md).

### `plan.changed` — a push about the plan, not about a run

```ts
params: { subscriptionId; planId; kinds: ("items"|"dependencies"|"risks"|"decisions"|"schedule"|"journal")[]; seq; at }
```

One frame per plan journal entry, on store-wide subscriptions only — a plan outlives every
run in it, so a run screen would be woken by work it is not showing.

`kinds` is coarse and is folded from the entry's *type alone*: the push never reads the
store. Almost everything includes `schedule`, because almost everything changes what may run
now, and everything includes `journal`, because every entry is one. A client is told which
areas to consider stale and re-reads the one list it is holding; `seq` is the plan journal's
per-plan, gap-free sequence number, so a frame already folded can be told from a new one.

There is no replay: `since` still refuses to travel without a `runId`, and the current answer
is one `schedule.get` away.

### `memory.changed` — project memory moved

```ts
params: { subscriptionId; at }
```

Added in **2.15** (#1397), behind the `project-memory` flag (incubating then, experimental since #1814): only a daemon with
the flag on sends it, only on store-wide subscriptions, and only to a subscriber holding
`memory.read`. It names no entry and has no cursor; `at` is the daemon's clock. It is sent
only for a change that can alter what that subscriber sees: one touching a shared entry or
their own person's. Like `plan.changed` it hears this process's writes. A client re-reads
`memory.list`. A 2.14 client drops it as a method it does not know.

### `coordinator.changed` and `coordinator.update` — a coordinator thread moved

```ts
"coordinator.changed": { subscriptionId; threadId; seq; status: "open" | "closed"; at }
"coordinator.update": { subscriptionId; threadId; turnId; updates: ({ kind: "text"; text } | { kind: "tool"; callId; tool })[]; at }
```

Added in **2.83** (#1880), behind the `coordinator` flag (experimental since #1908): only a daemon with the
flag on sends them, only on store-wide subscriptions, only to a subscriber holding
`coordinator.use`, and only about that subscriber's own threads; another principal's thread is
not heard of at all. `coordinator.changed` says a thread's journal reached `seq`; a client
re-reads `coordinator.threads.get` from the `nextCursor` of its last complete page.

`coordinator.threads.get` (and the thread `coordinator.threads.open` and `.close` answer with)
is one bounded page: the messages, turns, tool calls and actions changed after its `cursor` (or
`afterSeq`; neither means from the beginning), ordered by `changedSeq` (a message's `seq`), at
most `limit` items (default 200, at most 500) and at most `COORDINATOR_THREAD_PAGE_BYTES`
(512 KiB) of them, always at least one when any is left. `nextCursor` continues it; `complete`
says the page reached `thread.lastSeq`. A client upserts turns, calls and actions by id, reads
on until `complete`, and counts itself current through `lastSeq` only then.
`coordinator.cancelTurn` names the `turnId` it cancels and ends only that turn while it runs;
otherwise it answers `cancelled: false` with `reason` `ended` or `unknown`. `coordinator.stop`
stops only the caller's own work (the live sessions of the caller's threads, their running
turns and the mandates the caller granted) and counts only that. `coordinator.threads.list`
pages newest first by `cursor` and answers `nextCursor` while more threads match.
`coordinator.tools.call` is the agent's tool server's door, answered only for a coordinator
session's own tool credential; the stub refuses every call. `coordinator.update` streams a running
turn's output, coalesced like `agent.update`, and is never replayed: once said, it is in the
journal. Agent text is data: render it inert. An older client drops both as methods it does not
know.

**The action gate (2.85, #1885).** A coordinator tool that changes anything answers `waiting`
with an `actionId`; nothing has happened. `coordinator.actions.list` reads the caller's actions
with their exact `args`, and `coordinator.actions.decide` approves (naming the `argsDigest` it
read) or denies (with an optional note the agent hears). The daemon makes an approved call as the
approver, rechecking the approver's current credential, `coordinator.use` and the method's own
permission at the call, under an idempotency key derived from the action id, and only after the
approval and the call's start are durably journaled. Runs it starts are the approver's; their
events carry `actor.via: { coordinator, action }`. A pending action expires (24 hours by default)
into `expired`, never a yes; a call a restart left without an answer, or whose answer did not fit
the tool's contract (`receipt-malformed`), is recorded `unknown`, never made again. An approval
whose `executeBy` passes before the call reaches its handler is refused there: `failed`
(`lapsed`) with `attempted: false` on the action view, nothing attempted. Permission asks are never answered through it.

**Run tools and the admit field (2.87, #1893).** The tools that start or change runs
(`start_workflow`, `submit_request`, `cancel_run`, `continue_run`, `resume_run`,
`reconcile_admission`, `reconcile_continuation`) are actions like any other change. An admission's
preflight guards (workflow version, revision and configuration generation) are part of the approved
arguments and reach admission unchanged: a workflow or configuration that moved since is refused,
never re-pinned. The daemon fills in the target and the retry key (`coordinator:<actionId>`, so a
retried action replays its admission); the model can state neither. The run records the thread and
action it came through as `coordinator: { workspaceId, threadId, actionId, attribution: "verified" }`,
which the daemon derives from the call's `via` after it has checked the input: the public
`operator.admitRun` and `operator.submitRequest` commands, and the `start_workflow` and
`submit_request` tools over them, take no `coordinator` field, and one that carries it is refused.
The record is never authority: admission runs under the approver's credential and guards exactly as
without it. The daemon-to-daemon `runs.admit` takes an optional caller statement `coordinator:
{ workspaceId, threadId, actionId }`, listed as `coordinator` in `hello.admitFields`: from a call
made under `via` it must match it (and is filled in from it when absent) and is recorded `verified`;
from any other caller it is recorded `attribution: "caller-reported"`, and naming this daemon's own
workspace is refused. A caller never sends `attribution`: the statement has only `workspaceId`,
`threadId` and `actionId`, and one that carries more is refused. A client shows a `caller-reported`
record as that caller's unverified report, never as a run started through the coordinator. With the
flag off a daemon does not list it and refuses it. `requests.submit` never takes it.

**Mandates (2.88, #1894).** A mandate is one approved card that covers a bounded, named series of
actions: the agent asks with the coordinator-only `request_mandate` tool (`summary`, `tools`,
`workflows`, `runs`, `maxActions`, `expiresInMinutes`), which is always an ordinary action card
(`kind: "mandate"`). Only `start_workflow` and `submit_request` (on the exact workflow ids named),
and `cancel_run`, `resume_run`, `message_agent` and `set_session_control` (on the exact run ids
named, and the runs the mandate's own admissions started) can be covered; never
`publish_workflow_draft`, `respond_to_approval`, `revise_input`, `continue_run`, a draft tool,
another `request_mandate`, or a linked daemon (a mandate names none). Names are exact, never
patterns. A request over `coordinator.mandates` (`maxActions`, `maxHours`; `maxActions: 0` turns
mandates off) is refused. The owner approves it with `coordinator.actions.decide`, optionally
`narrow: { maxActions?, expiresInMinutes? }` (each at most what was asked, else `not-narrower`); the
daemon grants it as theirs, bound to the credential they approved with, after checking again that
they may approve every tool it names. Afterwards each call that changes something is proposed as
before and then checked, under the thread's action lock, against the active mandates (active,
unexpired, a use left, a tool and an exact target it names, on this daemon) and against the
approver's credential as it stands now (in force, still theirs, holding `coordinator.use` and the
method's permission, with the tool's class still `ask`). A covered action is decided by the mandate
(`mandateId`, `decidedBy` its approver; counted as a use in the same durable record) and made at once
through the same path as an approved card, as the approver, with `via: { coordinator, action,
mandate }` on the run's events, views and audit records; the tool call answers with the result and
`mandateId`. Anything else is an ordinary card: a mandate fails closed. `coordinator.mandates.revoke`,
`coordinator.stop` and closing the thread end mandates between calls, so a revocation takes effect
at the next call. A thread summary carries its active mandates with `used` and `remaining`
(`mandates`); `coordinator.mandates.list` reads every mandate with its `state` (`active`, `expired`,
`exhausted`, `revoked`, `stopped`, `thread-closed`). A mandate is never a permission grant and never
answers anything.

**Watches and notifications on the thread view (2.91, #1895).** A thread read
(`coordinator.threads.get`, and the thread open and close answer with) carries, whole on every page
and not paged, the thread's `watches`: every armed one, then the latest ended, at most
`COORDINATOR_THREAD_WATCHES_MAX`, each with its run, its conditions (`until`), when it was set and
expires, its `state` (`armed`, `fired`, `withheld`, `expired`, `cancelled` or `ended`; `endReason`
says exactly why it ended), `fireCount` and its latest fires (`waiting`, `told`, `withheld` or
`dropped`) as the daemon classified each run-log event, never the log's text. It also carries the
latest `notifications` the coordinator sent with `notify_user`: the agent's title and body, data shown
inert, and an id-only link. A thread summary says how many watches are armed (`watching`) and when
the last notification came (`lastNotification`). `coordinator.watches.cancel` (`coordinator.use`,
absent on `--read-only`) is the owner's cancel of one watch by its id, durable and idempotent; the
agent has no such tool. A watch's and a fire's id is on the wire only to be named back: a screen
shows a watch by its run and conditions. A watch on a linked daemon (#1900) also carries `daemon`
(the linked daemon its run is on, as the thread names it) and, while its polls do not reach that
daemon, `link` (`unreachable`, `since`, `lastHeardAt`); it may end `unreachable` (state `ended`, never
that the run finished), `link-changed` or `relay-ended` (state `withheld`), and a cancel stops its
polls. Each field is absent when there is nothing to carry, and from a daemon before 2.91.

**Linked daemons (2.89, #1898).** `coordinator.daemons.list` (`coordinator.use`) answers the
daemons this daemon's coordinator can reach, and is what the coordinator's own `list_daemons` tool
returns: `here` from the caller's narrowed discovery, then each id in `coordinator.linkedDaemons`, a
`remotes[]` entry enrolled with `purpose: "coordinator"` (`orrery remote enroll <id> --coordinator`,
or `remotes.enroll` from Settings). Each row has `id`, `name` (this daemon's name for it), `link`
(`here`, `dial`, or `relay` for the app relay, 2.90 below), `reachable`, `lastHeardAt`, `checkedAt`,
`target`, `protocol`, `orreryVersion`, `credentialExpiresAt` (set at issue), `tools` (the
coordinator's read tools that daemon offers now, from its own `hello.methods` and discovery, so a
daemon one release behind offers fewer) and, when it is not reachable, `problem: { reason, message }`.
A linked daemon is read with the coordinator credential it issued, under its own credential checks.
Before the credential is sent, a daemon that is not enrolled, whose record is unreadable, whose route
or this workspace changed, or whose credential is missing, another or expired is refused; the bearer
goes only over a tunnel presenting the enrolled host keys. On that one connection its `hello` must
name the enrolled workspace and a protocol this daemon speaks, and its discovery the enrolled
principal and nothing broader than the `coordinator` preset. Any failure, a lost connection included,
makes the row unreachable with no tools; it keeps only `lastHeardAt`. A daemon that names another
workspace stays refused, undialled, until it is enrolled again. What a linked daemon answers is data:
only ids, the protocol, a version-shaped `orreryVersion` and this daemon's own tool names reach the row.
`remotes.list` rows carry `coordinator`, the coordinator enrollment's own view (with `expiresAt`),
only with the flag on. The outside MCP `list_daemons` tool still lists this daemon alone.

**The app relay (2.90, #1903).** A coordinator on another daemon reaches the desktop app's bundled
daemon (loopback only, gone when the app quits) through the open app. On its socket to the
coordinator's daemon the app calls `coordinator.relay.offer { target, name }` (`coordinator.use`;
`{ withdraw: true }` takes it back), answered `{ relay: { daemon, principalId } }`: the relay's
linked-daemon id (`app-` and twelve hex digits of the bundled workspace id) and the principal the
bundled daemon must have issued the relay's `coordinator` preset credential to. The daemon then sends
`coordinator.relay.call { relay, call, method, params }` on that connection only, and the app answers
each with `coordinator.relay.result { relay, call, outcome, result | error }` (`{ accepted }`). Only
`COORDINATOR_RELAY_METHODS` are ever carried: `hello`, `operator.discover` and the read methods behind
the coordinator's read tools. The relay is a `link: "relay"` row of `coordinator.daemons.list`, shown
and usable only for the person who offered it, and routed exactly like a dialled link: before each
call the relay, its offering credential (still good, still holding `coordinator.use`) and the thread
owner are checked again, and every session asks `hello` and discovery through it, which must name the
offered store, `coordinator-<this workspace id>` and exactly the `coordinator` preset's reads. A call
with no answer in time, or a relay whose connection closes, is lost and said so; the bundled daemon is
then unreachable, never empty. Both methods are refused over `/rpc`. Off unless the person turns the
relay on in the app for that remote.

Starting a workflow through the relay is never a relayed call: the relay's credential stays read-only.
After the person approves a routed `start_workflow` in the coordinator's thread (a mandate never covers
it), the coordinator's daemon sends a start request on the same notification,
`coordinator.relay.call { relay, call, method: "coordinator.relay.start", params: { coordinator: {
workspaceId, threadId, actionId }, target, command, expiresAt } }`, waiting up to
`COORDINATOR_RELAY_START_WAIT_MS`; the request expires in the app `COORDINATOR_RELAY_START_MARGIN_MS`
before that. The app keeps its own deadline, fixed at receipt: that `expiresAt`, but never later than
`COORDINATOR_RELAY_START_WAIT_MS - COORDINATOR_RELAY_START_MARGIN_MS` after the request arrived; it
answers `expired` at it, whether the request is still waiting its turn or its prompt is open. The app
shows it to the person with every detail, whole (a request it cannot show whole, such as inputs too
long for its review, is `refused` with `too-large-to-review` before anything is asked or looked
up; with no app window to ask in, it is `refused` with `no-window`) and, only if they approve in the
app what it showed them (an approval of anything else is `refused` with `not-what-was-shown`), admits
the run on its bundled daemon with its own
credential: `runs.admit` under
`relayStartKey(relay, actionId)`, with `coordinator` stated (recorded `caller-reported`). It answers
`{ decision: "started", replayed, admission }`, `denied`, `expired`, `refused` (an app reason code,
nothing started) or `unknown` (approved, and the admission's answer lost); an error result is the
bundled daemon's refusal of the admission. The coordinator's daemon reports `started` as
`start_workflow`'s receipt, `denied`, `expired` and `refused` as failed with nothing made, and `unknown`
(or no answer in time) as unknown.

The app obtains the relay's credential from its bundled daemon with `coordinator.relay.credential`
(`permissions.grant`, `config.write` and `coordinator.use`; flag on; absent on `--read-only`):
`{ coordinator }` issues a fresh `coordinator` preset credential for `coordinator-<coordinator>` ending
within `COORDINATOR_RELAY_CREDENTIAL_TTL_MS` and never after the issuer's own, answered `{ issued: {
token, credentialId, principalId, expiresAt } }` once; `{ revoke }` revokes one the same issuer was
issued, and nothing else (`{ revoked }`). The app keeps the token in its main process only and revokes it
when the relay ends.

### `triggers.changed` — a feedback trigger moved

```ts
params: { subscriptionId; bindingId; kind: "binding" | "source" | "lane" | "effect"; prNumber?; batchId?; effectId?; at }
```

Added in **2.79** (#1852), behind the experimental `feedback-triggers` flag: only a daemon with
the flag on and a triggers source sends it, only on store-wide subscriptions, and only to a
subscriber holding `triggers.read`. It carries ids, never reviewer text, and has no cursor; `at`
is the daemon's clock. A client re-reads `triggers.get`. A 2.78 client drops it as a method it
does not know.
### `evals.changed` — an experiment moved

```ts
params: { subscriptionId; experimentId; at }
```

Added in **2.176** (#2474), behind the incubating `evals` flag: only a daemon with the flag on
sends it, only on store-wide subscriptions, and only to a subscriber holding `runs.read` who may
see the experiment. A trial started, finished or was graded, or the experiment started, ended, or
was held or picked up again; changes within half a second come as one frame. It says nothing of
what changed and has no cursor. A client re-reads `evals.experiments.get`. A 2.175 client drops it
as a method it does not know.

### `peers.changed` — a run's peer collaboration moved

```ts
params: { subscriptionId; runId; mailboxSeq; reason? }
```

Added in **2.100** (#377), behind the incubating `peer-collaboration` flag. A scoped
invalidation like `plan.changed`: something about the peers of the run tree rooted at `runId`
changed (a participant registered, advanced or closed, a message was admitted, delivered,
acknowledged, cancelled or expired). It names no participant or message. `mailboxSeq` is the
scope's mailbox journal sequence. It is not a run cursor, and is deliberately not called `seq`, so
a client that takes `runId` with `seq` as its cursor never folds it in. Gated like a run notification: `runs.read` and the
run visible. A store-wide subscription hears every scope, each named by its root run. A
run-scoped subscription hears the scope of the tree its run is in, even when it subscribed to a
child run, and the frame names the run it subscribed to, never the root. A client re-reads `peers.participants.list` and `peers.messages.list`. A 2.99 client drops it as
a method it does not know.

Since **2.166** (#2254) it is also sent when nothing was written and only an open participant's
presence may read differently: a turn the step sent, or a blocking `inbox_wait`, began or ended, or
the step took or let go of its session. Such a frame carries `reason: "presence"`, and its
`mailboxSeq` is the scope's last sequence, which may repeat an earlier frame's. Messages and
deliveries are as the last frame left them, so a client may re-read only
`peers.participants.list`. The daemon coalesces them per scope: at most one each half second, and
always one after the last change of a burst; a mailbox write inside that interval stands in for
the one due. A frame with no `reason`, or with a value this client does not know, means re-read
everything. A daemon whose `reason` a 2.165 client strips is read as before: re-read everything.
What it does not cover: a run lease lost or taken by another process sends nothing by itself;
presence read after that says so.

### Peer refusals — `PEER_WIRE_ERROR_CODES`

Added in **2.101** (#377). A peer method that refuses answers `error.code` from
`PEER_WIRE_ERROR_CODES` (`peers.ts`; the list is core's `PEER_ERROR_CODES`) with the daemon's
message and details, and `isPeerWireError` tells one apart. A client branches on the code, never
the message. `PEER_NOT_FOUND` is a participant or message that does not exist *or* that the
caller may not see, with the same message and details either way. `PEER_STATE` is a request the
message is past, such as `peers.messages.cancel` after every delivery was received;
`details.states` lists each delivery's state. A run the caller cannot read stays `RUN_NOT_FOUND`.

### `dashboard.signin.changed` — the browsers waiting to sign in moved

```ts
params: { subscriptionId; at }
```

Added in **2.106** (#2018), behind the experimental `daemon-dashboard` flag: only a daemon that
answers `dashboard.signin.pending` sends it (the flag on, token authentication, not
`--read-only`), only on store-wide subscriptions, and only to a subscriber holding `config.read`.
It fires when a request is made, approved, denied, voided or replaced, or ends, including by
expiry, which the daemon times itself. It names no request: the code stays behind the read. A
client re-reads `dashboard.signin.pending`. A browser session never receives it. An earlier client
drops it as a method it does not know.

### `hooks.changed` — the daemon's hooks may differ

```ts
params: { subscriptionId; at }
```

Added in **2.130** (#1938), behind the experimental `hooks` flag: only a daemon with the flag on
sends it, only on store-wide subscriptions, and only to a subscriber holding `config.read`. It
names no hook and has no cursor; `at` is the daemon's clock. `orrery serve` sends it when it
activates a configuration generation, and since 2.132 when `hooks.trust`, `hooks.revoke` or
`hooks.deliveries.retry` changes something through the daemon. Trust changed by `orrery hooks
trust` in another process, and deliveries the dispatcher ends, do not send it yet (the dispatcher
is not wired into `orrery serve`). A client re-reads `hooks.list`. A 2.129 client drops
it as a method it does not know.

## Hooks — `hooks.list`, `hooks.get`

Added in **2.130** (#1938), behind the experimental `hooks` flag (`docs/hooks.md`). Both are reads
under `config.read`, listed in `hello.methods` only while the flag is on; with it off they answer
`PROTOCOL_METHOD`. A `--read-only` daemon lists them too.

```ts
hooks.list  params: { scope?; event?; workflowId? }  result: { hooks: HookView[]; asOf }
hooks.get   params: { hookRef }                      result: { hook: HookView | null; asOf }
```

A `HookView` is one hook the active configuration generation declares: `hookRef` (its unique
reference, `daemon/<id>`, `workflow/<wf>/<id>` or `node/<wf>/<node>/<id>`), `hookId`, `scope`,
`source`, `workflowId?`, `nodeId?`, `events`, `match?`, `handler` (`command` or `http`, the kind
only), `enabled`, `counted` (whether `hooks.sources` counts its scope), `trust` (`trusted`,
`untrusted` with the trust store's reason, or `unknown`) and `lastOutcome?`, the hook journal's
latest delivery of it: `deliveryId`, `event`, `state`, `reasonCode?`, `attempts`, `runId?`,
`stepRunId?`, `at`. Definitions need only `config.read`, but a last outcome is run activity: a
caller that cannot read every run sees the latest delivery it may see, from a run it may read
(`runs.read` and that run's scope) or from the daemon's own journal, never one from another run,
a plan or memory journal. A view never carries a command's program, arguments or environment, an
`http` handler's address, headers or key, or anything a hook wrote. `hook: null` means no hook by
that reference in the active generation.

**2.131** adds the run log's side. `hook.ran` is an event (withheld from a client reading events
in 2.130 or earlier, keeping cursors) with `hookRef`, `hookId`, `event`, `deliveryId`,
`stepRunId?`, `handler?`, `outcome` (`ok`, `blocked`, `failed`, `timeout`, `skipped`),
`decision?` (gates), `reasonCode?` (a fixed code), `attempts`, `redelivery?`, `completion?`,
`exitCode?` and `durationMs?`: never stdout, stderr, a hook's reason or an error's message. An
`agent.permission` rule may carry `hooks: [{ hookRef, hookId, decision }]` (`ask` or `deny`), the
hooks that made it stricter, which an older client strips; a permission ask's `context.hook`
(`HookAskNoteSchema`) names the hooks whose `ask` made it an ask, by reference and id only.

## Hooks — trust, revoke, test and deliveries

Added in **2.132–2.134** (#1944), behind the experimental `hooks` flag: with it off none is in
`hello.methods` and each answers `PROTOCOL_METHOD`, so an older client sees nothing new. The acts
(`hooks.trust`, `hooks.revoke`, `hooks.test`, `hooks.deliveries.retry`) need the `hooks.trust`
permission, which only the owner preset holds and only with the flag on, and are absent from a
`--read-only` daemon. `hooks.deliveries.list` is a read under `config.read`.

```ts
hooks.trust             params: { hookRef; reviewed?: { definitionDigest; programDigest?; interpreterPath? } }
                        result: { trusted: false; review; asOf } | { trusted: true; hookRef; trustHash; programDigest?; trustedAt; asOf }
hooks.revoke            params: { hookRef }                      result: { hookRef; revoked; asOf }
hooks.test              params: { hookRef; fixture?: { event; run?; step? }; recorded?: { runId; seq; index? } }
                        result: { hookRef; deliveryId; event; matched; outcome; decision?; reasonCode?; completion; containment?; exitCode; durationMs; asOf }
hooks.deliveries.list   params: { hookRef?; runId?; state?; limit? }  result: { deliveries: HookDeliveryView[]; truncated; asOf }
hooks.deliveries.retry  params: { deliveryId }                   result: { delivery: HookDeliveryView; asOf }
```

**2.132.** Trust is two steps, as `orrery hooks trust` is. `hooks.trust` without `reviewed`
trusts nothing and answers the review: the hook's definition digest, its program's real path and
digest, and its interpreter's path. Sent back as `reviewed`, the store reads the program again
and trusts exactly that, or refuses `REVISION_STALE` (`details.stale` names what differs) if the
definition, the program's bytes or the interpreter changed since. A reference the active
generation does not declare is `HOOK_REFUSED` (`not-declared`). Saving or applying a
configuration never trusts anything. `hooks.revoke` ends trust at once for every run; `revoked:
false` means it was not trusted. Both are audited as `operation` records naming the reference and
digests only; a caller without `hooks.trust` is `AUTH_FORBIDDEN`, audited as a denial. Both send
`hooks.changed`. Error codes: `HOOK_UNTRUSTED` (`details.hookRef`, `details.reason`, the trust
store's reason), `HOOK_REFUSED` (`details.reason`, one of `HOOK_REFUSAL_REASONS`) and
`HOOK_BLOCKED` (a `step.pre` gate blocked the step).

**2.133.** `hooks.test` runs one hook once against a fixture (a version 1 lifecycle event; with
the run and step context its envelope needs when it names them) or a recorded event of a run the
caller may read, and reports its decision. A test runs the real program and may have external
effects: that it records nothing and changes no gate does not make it an effect-free preview. It
runs only after the daemon's authoritative writable-roots check (every directory agents can write
now, live sessions' included); a daemon that cannot make that check does not offer `hooks.test`
(it is not in `hello.methods` and answers `PROTOCOL_METHOD`), and a check that is missing or
fails is `HOOK_REFUSED` (`writable-roots-unavailable`) before anything starts. `orrery serve`
offers it wherever it wires live dispatch (#1944). It never loosens anything: an untrusted hook is
`HOOK_UNTRUSTED` and does not run; a disabled hook, one with no command, an event it does not
name, a program inside a directory agents can write, or a host with no containment (Windows,
macOS, a Linux host with neither route) is `HOOK_REFUSED` before anything starts. It goes through
the delivery's own launch checks, runner and containment, with an envelope under a fresh delivery
id of its own. `decision` is given only from a verified end (the pid-namespace route); elsewhere
`outcome` is `failed` with `reasonCode: completion-unverified`. Nothing is recorded or applied:
no journal, run log, trust or gate changes. The answer is fixed codes, ids, completion, exit code
and duration, never stdout, stderr or anything the hook wrote. A daemon with the check but no
source of run context for an envelope answers `recorded` with `HOOK_REFUSED` (`event-unavailable`).

**2.134.** `hooks.deliveries.list` lists the hook journal's deliveries, most recently changed
first, as `HookDeliveryView`s: `deliveryId`, `hookRef`, `hookId`, `event`, `source` (`run`,
`plan`, `memory`, `daemon`), `state`, `reasonCode?`, `attempts`, `reopened?`, `runId?`,
`stepRunId?`, `openedAt`, `updatedAt`, `notBefore?`, `completion?`, `exitCode?` and
`durationMs?`. Never an envelope, a daemon event's payload, a log's key, stdout or stderr. A
delivery in a run is listed only to a caller that may read that run (`runs.read` and its scope),
and a plan's or memory journal's only to one that may read every run, as `hooks.list`'s last
outcome; the daemon's own deliveries need only `config.read`. A `runId` the caller cannot read
lists nothing. `hooks.deliveries.retry` puts a `failed` delivery with an attempt left (of five)
back to `pending` under the same `deliveryId`; it goes on from the attempt it failed on, and its
next attempt is a redelivery. Anything else is `REVISION_STALE`; an unknown delivery, or one in a
run the caller cannot read, is `HOOK_REFUSED` (`delivery-unknown`). The dispatcher delivers it
when it next recovers; it is not wired into `orrery serve` yet.

### `ui.changed` — one of your views changed

```ts
params: { subscriptionId; viewId; seq; at }
```

Added in **2.141** (#1967), behind the incubating `agent-ui` flag: only a daemon with the flag
on sends it, only on store-wide subscriptions, and only to a subscriber holding `ui.read` who
owns the view. A change to another principal's view is not told to them at all. It names the
view and the last sequence number of its journal (`seq` on the view's summary in
`ui.views.list`), and carries no title, spec, note or comment. From 2.143 a comment added or
resolved is such a change too (`ui.feedback.list` has it). `seq` is not a resume cursor and there is
no replay: a client re-reads `ui.views.list`, where a deleted view is simply absent. Like
`plan.changed` it hears this process's writes. A 2.140 client drops it as a method it does not
know.

## The control methods

These mutation methods are omitted by a `--read-only` daemon. Coarse discovery
capabilities describe method families; they do not grant every operation in a family.
The [operation matrix](../daemon/src/auth/operations.ts) checks current permissions
and resource scope for each call:

| Operation | Required operation permission |
| --- | --- |
| `runs.start` | `runs.start`, scoped to the workflow |
| `runs.resume`, `runs.cancel` | `runs.control`, scoped to the run |
| `inputs.answer` | `inputs.answer`, scoped to the input; `always` additionally requires `permissions.grant` |
| `claims.release` | `claims.release`, scoped to the claim |
| `config.set` | `config.write` and `config.read` |
| `config.apply` | `config.write` |
| `dependencies.waive`, `decisions.decide`, `decisions.reopen`, `risks.update` | `plan.write` |
| `requests.submit`, `requests.reconcile`, `requests.admission`, `requests.admissions` | `plan.write` and `runs.start` |
| `runs.admit` | `runs.start`, scoped to the workflow |
| `admissions.get`, `admissions.reconcile` | `runs.start`; a Request receipt also needs `plan.write` |
| `runs.continue`, `continuations.reconcile` | `runs.control`, scoped to the run; a decision also needs `inputs.answer` |
| `inputs.revise`, `inputs.replaceRevision` | `inputs.answer` and `runs.control`, scoped to the run |

The admission, continuation and revision methods are installed only where their services
are (see the [method inventory](#method-inventory)); the template and workflow-draft writes
have [their own sections](#template-authoring--templates), and the
[operator aliases](#the-operator-methods) wrap these same services.

### `inputs.answer` — settle an open gate or permission ask

```ts
params: { requestId; runId?; optionId; note?; always?: { decision: "allow" | "deny" };
          live?: LiveDecisionTarget; resume = true }
result: { requestId; runId; answer; permission?; run?; asOf }
```

`optionId` is an option's **`id`** (the free text, for a question that offers none).
For a durable workflow gate, `resume` re-drives the run under this daemon's lease and
returns once it is parked again or finished, so `run` is a settled status rather than
a snapshot mid-flight. `resume: false` records the durable answer without resuming,
as with `orrery answer --no-resume`.

For a live permission callback, copy the selected input's `input.live.target` into
the answer's `live` field. The read wrapper (`LiveInputViewSchema` in [`live-input.ts`](src/live-input.ts)) is `{ target, state }`;
the answer takes the nested target alone. Its `instanceId`, `sessionId`, `turnId`,
`invocationId`, `runId`, `stepRunId` and `requestId` identify the original callback.
The answer schema (`InputsAnswerParamsSchema` in [`control.ts`](src/control.ts)) permits omission for durable gates;
the [live-answer handler](../daemon/src/control.ts) requires it for a live reply,
rechecks current server-bound authority and callback/lease availability, and refuses
`resume: false` with `NOT_SUPPORTED`. Delivery goes to the original valid turn.
An expired or unavailable owner cannot be recovered by reusing the identity. See
[live input continuity](../../docs/live-input-continuity.md) for these lifetime rules.

Answering a *permission* ask allow-once / allow-always / deny is: the allow option's id;
the allow option's id plus `always: { decision: "allow" }`; the reject option's id. The
standing rule an "always" answer implies is appended to the workspace permission sidecar
(ADR 0009) and `permission` carries `recordAlwaysDecision`'s own `rules` / `added` /
`alreadyPresent` / `refused` **verbatim** — a button that promises "Orrery will not ask again"
has to be able to check whether that is true, and `refused` is the case where it is not.

`always.decision` is stated by the client rather than inferred from the option id, because
those ids are the *agent's* and a standing permission grant is the last place to guess.
The one-time answer has to go the same way, though. Permission-ask options from an ACP
`reject_once` / `reject_always` kind carry `destructive: true`. When an ask marks any option
that way, the daemon refuses with `NOT_SUPPORTED` an `always: { decision: "deny" }` whose
`optionId` is not destructive, and an `always: { decision: "allow" }` whose `optionId` is.
The refusal comes before anything is answered or written. An ask recorded before options
carried the mark is taken as stated.

`note` is why this option and not which one. It does not reach the workflow, which branches on
the option id alone, and it **does** reach the run's log as of #238: `human.answered` carries
it beside the answer, so a client may show it as something the run recorded, because it is.
Until then the daemon wrote it to the *operator's* log — a person's reasoning attached to
whichever terminal the daemon was logging to, and to nothing that outlived the run.

`INPUT_ANSWERED`, `INPUT_OPTION_UNKNOWN`, `RUN_NOT_WAITING`, `RUN_LEASED_ELSEWHERE`.

### `runs.resume` / `runs.cancel`

```ts
params: { runId }                      result: { run: RunSummaryView; asOf }
params: { runId; reason? }             result: { run: RunSummaryView; asOf }
```

`runs.resume` walks up to the topmost parked ancestor and re-attaches on the way down, so a
gate answered inside a child continues the tree and not just the child. `runs.cancel` closes
the run and the children it is waiting on.

Both refuse a run another **live** process is interpreting, immediately and with that
holder's pid and host (`RUN_LEASED_ELSEWHERE`). They never wait on a lease: a client on an
open HTTP call cannot tell waiting from hanging. A *lapsed* lease is not a refusal — its
holder stopped heartbeating, so the next interpreter takes it over, which is what the ttl is
for.

### `runs.start` — direct workflow launch with optional existing associations

```ts
params: { workflowId; vars = {}; workflowVersion?; expectedWorkflowRevision?;
          expectedConfigGeneration?; idempotencyKey?; requestId?; workItemId? }
result: { runId; run: RunSummaryView; asOf }
```

Direct launch creates a run for the selected workflow; it does not implicitly create a
Request or decompose it into work items. Optional `requestId` and `workItemId` associate
existing documents. The [orchestrator](../engine/src/orchestrator.ts) reads and validates
them before creating the run: a supplied Request must exist, a supplied work item and
its Request must exist, and supplying both requires matching associations. Missing or
mismatched documents fail with `RUN_STATE`. Provisioning also reads these associations;
the launch is not document-read-free. Valid associations are recorded on `run.created`
and exposed on `run.changed`.

The [resource guard](../daemon/src/auth/guard.ts) additionally requires `plan.read`
when `requestId` is supplied, and both `plan.read` and `plan.write` for `workItemId`.
Workflow launch authority alone does not make those workspace documents accessible.

`workflowVersion` and `expectedWorkflowRevision` are the exact pair
`workflows.validateInputs` returned; a stale revision is `WORKFLOW_INVALID`.
`expectedConfigGeneration` names the active configuration generation the caller reviewed.
If another one is active the launch is refused with `CONFIG_STALE` ("active configuration
changed; refresh before launching"), unless the two record the same configuration, as they do on
either side of a restart that changed nothing (#2677); and a daemon without configuration generations
refuses the guard with `NOT_SUPPORTED`.

**Under default `orrery serve`, `runs.start` is a durable admission.** Where retry admission
is wired, which a writable token-mode `orrery serve` does, `runs.start` goes through the
same admission as [`runs.admit`](#runsadmit--admissionsget--admissionsreconcile--durable-direct-admission),
under the same `run.admit` operation kind, and then waits as it always has:

- `idempotencyKey` identifies one launch intent and must be 1–128 UTF-8 bytes; anything
  else is `WORKFLOW_INPUT_INVALID`. Sending the same key with the same command again returns
  the original admission instead of starting a second run. The same key with a different
  command is `RETRY_CONFLICT`. Without a key there is no deduplication. Since 2.77, a key whose
  claim an operator compacted (`orrery store retries compact`, #399) answers `RETRY_EXPIRED`
  with `details: { operationId, admissionId?, runId?, requestId? }`; nothing new is admitted.
- An `accepted` admission is settled as before: the call drives the new run under this
  daemon's lease and returns `{ runId, run, asOf }`.
- **Anything short of `accepted` is a refusal, not a receipt.** It is `RUN_STATE` "Run
  admission requires reconciliation", with the receipt in `details`: `state` (`prepared` or
  `recoverable-failure`), `admissionId`, `operationId`, and `runId?` / `failure?`. Bounded
  contention is `RUN_STATE` "Run admission is in progress", with
  `details: { state: "in-progress", operationId, recovery: "inspect-or-retry" }`. Either
  way, `details.operationId` is what `admissions.get` and `admissions.reconcile` take.

Without retry admission (an `--unauthenticated-loopback` daemon, or an embedder that wires
none) `runs.start` launches through the orchestrator directly, and an `idempotencyKey` is
refused with `NOT_SUPPORTED` ("Retry admission is not configured").

### `runs.admit` / `admissions.get` / `admissions.reconcile` — durable direct admission

```ts
params: { workflowId; vars?; workflowVersion?; expectedWorkflowRevision?; expectedConfigGeneration?;
          requestId?; workItemId?; idempotencyKey?;
          expectedScope?: { principalId; workspaceId } }
result: { operationId; admissionId; state: "prepared" }
      | { operationId; admissionId; state: "accepted"; runId }
      | { operationId; admissionId; state: "recoverable-failure"; runId?;
          failure: { code; message; recovery: "reconcile" } }

params: { operationId } // "retry_" and a UUID; the same for both
result: { state: "resolved"; operationId; replayed: boolean; result }
      | { state: "in-progress"; operationId; recovery: "inspect-or-retry" }
```

`runs.admit` is `runs.start`'s durable admission without the wait. It returns the receipt
once admission is recorded, and an `accepted` run's first execution is dispatched in the
background. Only `accepted` promises admitted work, and it is neither completion nor
attachment: `runs.get`'s `admissionExecution` says what is known about that first
execution. Bounded contention is `RUN_STATE` "Run admission is in progress" with the
`in-progress` envelope in `details`, never a fabricated receipt. Params are strict, and the
params schema itself holds `idempotencyKey` to 1–128 UTF-8 bytes, so a bad key is
`PROTOCOL_MESSAGE` here; a good one deduplicates exactly as it does for `runs.start`.
`expectedScope`, when it is given, must name the caller's own verified principal and the
daemon's workspace, or the call is `AUTH_FORBIDDEN` before anything is admitted. The
resource guard applies `runs.start`'s `requestId` / `workItemId` grants.

Since 2.78 (#1852), `expectedGitRefObject` goes with `gitRef`: the full lowercase hex id of the
object the ref must name (for an annotated tag, the tag object). The daemon still checks the ref
as for `gitRef` alone, then ends the admission with the final refusal `GIT_REF_MOVED` unless the
ref names exactly that object. Like any `GIT_REF_MOVED`, it is final for the idempotency key, even
if the ref moves back. Without `gitRef` it is `WORKFLOW_INPUT_INVALID`. Ask `hello.admitFields`
for `expectedGitRefObject` before sending it; an older daemon refuses the field.

`admissions.get` inspects and `admissions.reconcile` recovers a retained operation by
`operationId`. Only the caller's own operations in this workspace are found; anything else
is `RUN_STATE` "Retry operation is unavailable". A compacted operation (#399) is `RETRY_EXPIRED`, with
the ids its receipt had. `result` is the retained receipt of the
operation's own kind, a `requests.submit` receipt (with `requestId`, and needing
`plan.write`) or a `runs.admit` / `runs.start` one. Reconciling an `accepted` direct
admission whose run never attached dispatches it.

**Only two operation kinds can be inspected or reconciled here: `request.submit` and
`run.admit`.** The same retry facility also keeps `revision.submit`, `revision.replace` and
`run.continue` operations, but an `operationId` of those kinds is refused with
`NOT_SUPPORTED` ("This operation's receipt dispatcher is not installed"), even though the
`in-progress` envelope their own methods return says `inspect-or-retry`. A continuation
has `continuations.get` / `continuations.reconcile` by `continuationId`. A revision is
recovered only by sending the same `idempotencyKey` and command to its method again; its
current state is `inputs.revisionPending`, and `inputs.list`'s `pendingRevisions` finds the
target. See [admission retry](../../docs/admission-retry.md) for comparison rules, limits and
quotas (`RETRY_LIMIT`).

### `runs.continue` / `continuations.get` / `continuations.reconcile` — durable continuation

```ts
params: { command: { runId; expectedBoundary; decision?: { requestId; optionId; note? } };
          retry = { idempotencyKey? } }
result: { state: "resolved"; operationId; replayed: boolean; result: ContinuationReceipt }
      | { state: "in-progress"; operationId; recovery: "inspect-or-retry" }

params: { continuationId } // "ct_" and a UUID; the same for both
result: ContinuationReceipt

ContinuationReceipt: { operationId; continuationId; runId; expectedBoundary;
                       state: "prepared" | "accepted" | "blocked" | "settled";
                       blockedReason?: "authority-unavailable" | "leased" | "unsafe-boundary"
                                     | "generation-unavailable" }
```

The durable counterpart of `runs.resume`, and of `inputs.answer` plus resume when a
`decision` is included (`optionId` and `note` at most 16,384 characters). `expectedBoundary`
is copied from [`runs.get`](#runsget--one-runs-tree)'s `continuation.expectedBoundary`, an
opaque guard the daemon issues only for a boundary it supports; a client never builds one.
If the run has moved on, the call is `CONTINUATION_STALE` ("Continuation boundary has
changed"). Admission writes one protected decision-plus-dispatch marker and returns;
execution is attached in the background, and the receipt moves on to `settled`, or to
`blocked` with a `blockedReason`. The retry key follows the shared 1–128-byte rule.

`continuations.get` reads a receipt and needs `runs.read` on its run. `continuations.reconcile`
needs the original principal and `runs.control` (and `inputs.answer` when the original
included a decision), and may attach execution. An unknown, foreign or rewound continuation
is `RUN_STATE` "Continuation is unavailable"; durability that cannot be verified is
`RUN_STATE` with `details.uncertain: true`. A run past 100,000 events is refused with
`NOT_SUPPORTED`. The archived
[continuation composition](../../docs/archive/runtime-operator-integration.md#current-continuation-composition)
record lists the boundaries supported when it was written.

### `inputs.revise` / `inputs.revisionPending` / `inputs.replaceRevision` — explicit corrections

```ts
params: { command: { target: RevisionTarget; actionId; payload; supersedesRevisionId? };
          retry: { idempotencyKey? } }                                    // inputs.revise
params: { target: PendingRevisionTarget }                                 // inputs.revisionPending
params: { command: { target: PendingRevisionTarget; expectedRevision; payload };
          retry: { idempotencyKey? } }                                    // inputs.replaceRevision

RevisionTarget: { runId; stepRunId; requestId; destinationId; expectedRevision }
PendingRevisionTarget: { runId; revisionId; destinationId; attemptId }
payload: { kind: "text"; text } | { kind: "values"; values }

result: { state: "resolved"; operationId; replayed: boolean; result: RevisionReceipt }
      | { state: "in-progress"; operationId; recovery: "inspect-or-retry" } // revise, replace
RevisionReceipt: { revisionId; target; state: "pending" | "delivered" | "rejected" | "superseded";
                   attemptId; currentRevisionId; expectedRevision }
result: { target; expectedRevision; state; payload?; boundary?; replacementAllowed;
          unavailableReason?: "delivered" | "target-changed" | "cancelled"
                            | "delivery-uncertain" }                      // revisionPending
```

A revision-enabled gate offers "Request changes" as an action of its own. `inputs.revise`
records a correction for the workflow-declared destination together with the exact branch
decision, as one commit, with no separate `inputs.answer`. Its `target` and `actionId` come
from the input's [`revision`](#inputslist--the-attention-surface) field, and that option
cannot be chosen through `inputs.answer`. `inputs.replaceRevision` swaps the payload of the
one undelivered correction at a destination and attempt, by compare-and-swap on
`expectedRevision`, and stays available after the gate has closed. A payload is at most
64 KiB, the whole params at most 256 KiB, nesting at most 32 deep, and a retry key 1–128
UTF-8 bytes. A target or version that no longer accepts the correction is `REVISION_STALE`.

`inputs.revisionPending` needs `runs.read`; its `payload` and `boundary` come back only to a
caller who also holds `inputs.answer` and `runs.control`. A lost `inputs.revise` or
`inputs.replaceRevision` response is recovered by sending the same key and command again,
not through `admissions.get`. See [revision input](../../docs/revision-input.md).

### Request admission — conditionally installed shared service

`requests.submit`, `requests.reconcile`, `requests.admission` and `requests.admissions`
are implemented. The [method table](../daemon/src/methods.ts) installs them only when
control, the Request submission model and its authority provider are present;
[production serve wiring](../cli/src/commands/index.ts) supplies those dependencies.
Inspect the caller's current `hello.methods` rather than assuming every daemon exposes them.

The [Request protocol schema](src/request-submission.ts) defines submission commands
with optional `idempotencyKey`, reconciliation/inspection by `admissionId`, and listing.
The [operation guard](../daemon/src/auth/guard.ts) requires both `runs.start` and
`plan.write` for these methods; the shared service additionally enforces workspace,
workflow scope and current admission authority. The receipt records
durable acceptance, separately from execution attachment or completion. See
[Request submission](../../docs/request-submission.md) for typed launch guards, result
states and the CLI/daemon retry boundary, and
[admission retry](../../docs/admission-retry.md) for exact retained envelopes.

### The plan writes — `dependencies.waive`, `decisions.decide`, `decisions.reopen`, `risks.update`

```ts
params: { planId; dependencyId; rationale? }      result: { dependency: DependencyView; asOf }
params: { planId; key; option; rationale? }       result: { decision: DecisionView; choice; recommended?; asOf }
params: { planId; key }                           result: { decision: DecisionView; reopenedDependencyIds; asOf }
params: { planId; key; status }                   result: { risk: RiskView; asOf }
```

Not guarded by a run lease, because a plan is not a run: what serialises them is
one `PlanService` instance's in-memory per-plan queue. Per-file locks protect document
updates, but the document and journal writes are separate persistence operations, not
a cross-process transaction. Each write journals with
`PlanOrigin { kind: "human", actor: "daemon" }` — the same shape `orrery plan` writes with
`actor: "cli"`. The journal is the audit trail, and "a human, through the daemon" is the
honest entry: these only ever run because a person pressed something.

**Automatic matrix decisions preserve an already-decided choice** (#104). Explicit human
decisions can replace it without reopening. Deciding one the
same way again is idempotent and journals nothing; deciding it *differently* re-decides it,
which is what asking for it means. `recommended` comes back beside the choice when the
decision has a matrix, so a client can show that a person went against it without the daemon
deciding what that means. An option the decision does not offer is `PLAN_INVALID` — the
daemon does not fall back to the matrix on a person's behalf.

`decisions.reopen` names the dependencies it set back to `open`, because that is the
consequence: items that were dispatchable a moment ago are not any more.

`risks.update` moves a risk along `open → mitigating → mitigated | accepted | realized →
closed`. Accepting one is how an item held above the plan's appetite is released without
changing the appetite. Only `status` may be set from here.

### `claims.release` — take a work item back from a dead run

```ts
params: { workItemId; force = false }
result: { claim: ClaimView; note?: string; asOf }
```

A claim is never released on its own (#88): a finished run keeps its items so they are not
dispatched twice, and a claim outlives the process that took it. This is the operator's act,
and it is **refused with `RUN_STATE` while the owning run could still resume** — running,
paused or waiting — unless `force`. `ClaimView.owner.releasable` from `claims.list` predicts
which it will be, so a confirmation can be honest before the call rather than after it.

`note` is what releasing did *not* fix: the claim decides who may launch the item, but the
item's own status is projected from the owning run's log, and a dead run's log never moves
on — so an item left `in-progress` is still treated as running by the scheduler. It is the
same sentence `orrery claims release` prints.

## The agent methods

`agents.list` requires `agents.read`; `agents.ping` requires `agents.ping`, as defined
by the [operation matrix](../daemon/src/auth/operations.ts). A `--read-only` daemon
can expose both, subject to current caller authority. Listing reads in-process health;
ping spawns an agent to perform a handshake and updates that health. Neither drives
a workflow run or acquires its lease; discovery is not permission to spawn an agent.

### `agents.list`

```ts
params: {}
result: { agents: AgentView[]; claims: ClaimView[]; asOf }
```

Every *configured* agent in config order, contacted or not. `AgentView`: `id`, `name?`,
`kind?`, `command?`, `defaultModel?` (since 2.34, #1369), `hostId`,
`hostType?` (`local` | `ssh`, since 1.5), `roles`, `state` (`unknown` | `ok` | `degraded` |
`down`), `lastHandshakeAt?`, `lastSeenAt?`, `roundTripMs?`, `consecutiveFailures`,
`lastError?`. `hostType` is absent only when the host has left the config under the agent —
the transport is not guessed. `kind` is the product the command starts, read from the
command's file name by `agentKindOf` (`claude`, `codex`, `gemini`, `copilot`, `cline`,
`opencode`, `pi`), `orrery-daemon` for a delegating agent, or `custom`; a plain string, so a
newer daemon's kind parses. `command` is the configured executable only: no argument or
environment value is on this view. Health is in-process and does not
survive a restart, so a freshly started daemon says `unknown` for all of them rather than
claiming `ok`; `degraded` means the handshake worked but only after one failed, and there is
deliberately no latency rule.

**Two timestamps, because they answer different questions (#227).** `lastHandshakeAt` is when
Orrery last *established* a connection — what `state`, `roundTripMs` and `consecutiveFailures`
are all about. `lastSeenAt` is when the agent last said anything, and it moves with its
output. A per-run pooled session handshakes once and then talks for an hour, so one timestamp
would have to choose between "the connection is an hour old" and "it spoke a second ago".

`claims` is what is being worked right now, projected exactly as `claims.list` projects it:
the surface's second question, after "is it up", is "and what is it on".

### `agents.ping`

```ts
params: { agentId; cwd? }
result: { agent: AgentView; ok; roundTripMs?; error?; asOf }
```

Spawns the agent, completes the ACP handshake, closes, and records the result — in the
daemon's own process, so what it proves is that *the daemon* can reach the agent. It pushes
`agent.changed` afterwards rather than leaving the caller to re-list. A failed handshake is a
result and not an error envelope: "down, and here is why" is what the caller asked.

`orrery ping <agentId>` calls this when a daemon answers on the configured address, and
otherwise falls back to an in-process handshake — saying, in those words, that it recorded
nothing (#225).

## The operator methods

Sixteen `operator.*` methods, six reads and ten mutation aliases, are a bounded and
allowlisted surface over the methods above for non-UI clients; the
[MCP operator](../../docs/mcp-operator.md) is built on them. They exist only on a token-mode
daemon with a workspace identity and the operator projection sources, which `orrery serve`
supplies; `operator.hostResources` needs a host-resource source instead, which a token-mode
`orrery serve` supplies too. The `owner` and `client` credential presets grant its
`host.telemetry.read`. Every
one but `operator.discover` takes `target: { workspaceId, instanceId }`,
which must equal `hello.identity`; any other is `RUN_STATE` "Target changed; discover the
deployment again" (the host read says "Resource target or observation changed; discover
again"). Each call checks the caller's original credential again, rather than the
authority it had when it connected. See [schemas](src/operator-reads.ts) and
[contracts](src/operator-mutations.ts).

### Reads

```ts
operator.discover    params: {}
                     result: { target; protocol; orreryVersion; principalId; authentication: "credential";
                               scope: { runs; workflows; permissions; allPermissions? }; operations: string[];
                               collections: string[]; hostReadingMethods?: string[]; asOf }
operator.page        params: { target; collection; runId?; workflowId?; workflowVersion?; stepRunId?;
                               requestId?; status?; planId?; itemId?; cursor?;
                               limit = 50 }                                   // limit at most 100
                     result: { target; items: OperatorRow[]; asOf; revision; nextCursor?;
                               truncated: boolean; restartRequired: boolean }
operator.config      params: { target }
                     result: { target; activeGeneration; activeRevision; savedRevision;
                               state: "active" | "pending" | "restart-required" | "invalid"; asOf }
operator.preflight   params: { target; purpose: "request" | "workflow"; workflowId?; workflowVersion?;
                               expectedWorkflowRevision?; expectedConfigGeneration?; vars = {};
                               overrides?; request?: { title; body; source; labels } }
                     result: { target; workflowId; workflowVersion; expectedWorkflowRevision;
                               expectedConfigGeneration; validation; inputSchema?; selections?;
                               itemWorkflow?; templatePack?; asOf }
operator.artifact    params: { target; runId; artifactId; maxBytes = 16384 }  // at most 16 KiB
                     result: { target; artifact: OperatorRow; text?;
                               omitted?: "binary" | "tooLarge" | "sensitive"; asOf }
operator.hostResources params: { target; protocol? }  // protocol: only if hostReadingMethods lists it
                     result: the host-resource snapshot
```

`operator.discover` says who the caller is, what it may do (`operations`, from the same
filter as `hello.methods`) and which `collections` it may page. `scope.allPermissions` (2.195) is every
permission it holds; `scope.permissions`, which earlier clients read, takes at most 32 and leaves out
those added since. `operator.preflight`
resolves a launch against the active generation, with no side effects, and returns the guards
(`workflowVersion`, `expectedWorkflowRevision`, `expectedConfigGeneration`) that
`operator.admitRun` and `operator.submitRequest` require. `operator.hostResources` is the
advisory host read in [host resources](../../docs/host-resources.md). A token-mode
`orrery serve` mounts it, and samples the host only when a caller holding
`host.telemetry.read` asks.

`operator.page` reads one collection. Its grant is checked before its params are validated:

| Collection | Grant | Needs `runId` |
| --- | --- | --- |
| `runs` | `runs.read` | no |
| `steps`, `children`, `events`, `inputs`, `provenance` | `runs.read` | yes |
| `artifacts` | `artifacts.read` and `runs.read` | yes |
| `workflows`, `graph` | `workflows.read` | no, but a caller with a restricted workflow scope names `workflowId` or `runId` |
| `requests`, `items` | `plan.read` | no |
| `choices` | `config.read` | no |
| `agents` ¹ | `agents.read` | no |
| `plans` ¹ | `plan.read` | no; `planId` names one plan |
| `planItems`, `schedule` ¹ | `plan.read` | no, but `planId` is required; `schedule` takes `itemId` |

¹ Protocol 2.84 (#1882), paged only with the `coordinator` flag on; with it off the
daemon refuses them, and discovery lists none of them. With the flag on, `inputs` also takes no
`runId` and then reads every run the caller can see, and `runs` takes `status`, a list of display
statuses. A 2.84 filter given to any other collection is `PROTOCOL_MESSAGE`. `agents` rows carry
health, host and session counts, then one `session-slots` row; `planItems` rows are a plan's
work items in schedule order, then its open decisions and open risks; `schedule` rows are what
the scheduler has ready, waiting, held or unschedulable, with its `reasons`.

A page stops at `limit` rows, or earlier when its JSON would pass
`(OPERATOR_MAX_RESULT_BYTES − 4096) / 3` bytes, `OPERATOR_MAX_RESULT_BYTES` being 256 KiB;
that leaves room for escaping and for an MCP reply that carries the page twice. Either way
it is `truncated: true` with a `nextCursor`. A row over 12 KiB
arrives as `{ id, kind, runId?, omitted: ["oversized-item"] }`.

**A stale cursor is a page, not an error.** A `nextCursor` is opaque, signed with a key this
daemon process holds, and bound to the caller, their scope and grants, the filter and the
collection's `revision`. When a cursor does not verify, was issued for a different binding
or revision, or the collection changes while the page is being read, the answer is an
ordinary result with `items: []`, `truncated: false` and `restartRequired: true`: page again
from the start, without a cursor. A daemon restart makes every old cursor stale. There is no
`OPERATOR_CURSOR_STALE` error code. See
[bounds and freshness](../../docs/mcp-operator.md#bounds-freshness-and-non-secret-projections).

### Mutations

The ten aliases adapt the authenticated services above and own no durable state of their
own. Each is installed only when the service it adapts is (see the
[method inventory](#method-inventory)), and `hello` lists each as a capability of the same
name.

| Alias | Adapts | Grant |
| --- | --- | --- |
| `operator.submitRequest` | `requests.submit` | `runs.start` and `plan.write` |
| `operator.admitRun` | `runs.admit` | `runs.start` |
| `operator.admission` | `admissions.get` | `runs.start` |
| `operator.reconcileAdmission` | `admissions.reconcile` | `runs.start` |
| `operator.cancel` | `runs.cancel` | `runs.control` |
| `operator.answer` | `inputs.answer` | `inputs.answer` |
| `operator.continueRun` | `runs.continue` | `runs.control` |
| `operator.continuation` | `continuations.get` | `runs.read` |
| `operator.reconcileContinuation` | `continuations.reconcile` | `runs.control` |
| `operator.revise` | `inputs.revise` | `inputs.answer` and `runs.control` |
| `operator.liveSession` | `runs.liveSession` | `runs.read` |
| `operator.controlSession` | `runs.liveSession`, then `runs.controlSession` | `runs.control` and `runs.read` |

Where they differ from the methods they adapt:

- **A retry key is required.** `operator.submitRequest`, `admitRun`, `continueRun` and
  `revise` take `retry: { idempotencyKey }`, 1–128 UTF-8 bytes, and the key cannot be left
  out.
- **The launch guards are required.** The `command` of `operator.admitRun` and
  `operator.submitRequest` must carry `workflowId`, `workflowVersion`,
  `expectedWorkflowRevision` and `expectedConfigGeneration`, which is what
  `operator.preflight` returns. `admitRun`'s command has no `idempotencyKey` of its own.
- **Contention is a result.** `operator.admitRun`, `submitRequest`, `admission` and
  `reconcileAdmission` return the `resolved` / `in-progress` envelope rather than throwing.
  `operator.reconcileAdmission` also settles an accepted Request admission through
  `requests.reconcile` and refuses with `RUN_STATE` if the two disagree.
- **`operator.cancel`** takes `{ target, runId, reason? }`, with `reason` at most 2,000
  characters, and returns `{ runId, asOf }`.
- **`operator.answer`** takes a `decision` that is either
  `{ lifetime: "durable"; runId; stepRunId; requestId; optionId; note?; resume: false }`,
  which records the answer without resuming the run, or
  `{ lifetime: "live"; live; optionId; note? }` for a live permission callback. It returns
  `{ runId, requestId, asOf }`.
- **`operator.admission`, `reconcileAdmission`, `continuation` and
  `reconcileContinuation`** take `{ target, operationId }` or `{ target, continuationId }`.

## The dashboard reads (2.92 to 2.99)

Two reads for the daemon dashboard, behind the experimental flag `daemon-dashboard` and only
on a token-mode daemon with a workspace identity. With the flag off neither is installed, so
neither is in `hello.methods`. Both are read-only, take a bearer credential like every other
method, and answer over HTTP and the socket. See [schemas](src/dashboard.ts), the fixtures in
[`fixtures/dashboard-v1`](fixtures/dashboard-v1/README.md) and
[ADR 0015](../../docs/adr/0015-daemon-dashboard.md).

```
dashboard.session    params: {}
                     result: packet "session"  — data: { protocol; mode: "read-only";
                               role: "standalone" | "hub"; scope; sections; limits;
                               credentialExpiresAt? }
dashboard.overview   params: { since?; protocol? }  // protocol: for a hub, only if hostReadingMethods lists it
                     result: packet "overview" — data: { daemon; runs; attention; sessions;
                               agents; host }, or { unchanged: true } when `since` is
                               the current revision
```

Every reply is one packet: `{ schema: { major, minor }, kind, context: { workspaceId,
instanceId, principalId }, asOf, revision, data }`. A reader refuses a `schema.major` it does
not know and ignores fields it does not know inside one it does. `revision` is opaque and
bound to the daemon process, the caller and the counted values; it moves when a count, a
health state, a section's state, the host sample or the daemon boot changes.

`since` at the current revision answers `{ unchanged: true }`, which says that every count
and every discrete state in the packet the caller holds is still current. For the host
section that includes each metric's `status` and `reason`, whether the snapshot's own
`ageMs` has reached `expiresAfterMs`, the capabilities and the warnings. A held sample is
aged on every read, and a metric that crosses its expiry and turns `stale` moves the
revision although the sample (`sequence`) is the same. Ages and clocks (`ageMs`,
`observedAt`, `collectedAt`, `asOf`) are not in the revision, so time passing moves it only
at such a boundary. A reader that shows an age adds the time between
the held packet's `asOf` and the new one; it never derives a status from that age, because a
status change always arrives as a full packet.

Each section of the overview carries its own state, and a missing value is never a zero:

| State | Meaning |
| --- | --- |
| `ok` | `value` is present |
| `forbidden` | the caller does not hold the section's grant; the read was not made |
| `unavailable` | the daemon cannot supply it now: `reason` is `no-source`, `busy` or `failed`, never the error's text. A daemon with no host collector answers this for `host` |
| `not-measured` | nothing on this daemon measures it. In the contract for later sections; no section or part answers it in 2.93 |

| Section | Grant | Value | Equals the caller's own |
| --- | --- | --- | --- |
| `runs` | `runs.read` | a count per status and their `total` | `runs.list` totals, one status at a time |
| `attention` | `runs.read` | `waiting` | `inputs.list` |
| `sessions` | none | `inUse`, `cap?`, `queued` | `hello.sessionSlots` |
| `agents` | `agents.read` | a count per health state and their `total` | `agents.list` |
| `host` | `host.telemetry.read` | the host-resource snapshot, without workstream counts, in the shape `protocol` reads; the dashboard's own page is always sent the current one | `operator.hostResources` |

The daemon makes each of those reads as the caller, through the same guard, so a count is
never larger than the one the caller could read directly, and a section the caller may not
read costs no denial in the audit log. The sections, and the eight run counts inside `runs`,
are separate reads and not one atomic snapshot: a run that changes status while they are
taken can be counted under both statuses or under neither, and `total` is the sum of the
eight as read. The next packet corrects it. Neither reply carries a run's variables, agent
output, an artifact body, error text or configuration.

The row schemas the dashboard shares with other read clients (a run row, an attention item,
page and text limits, the strict JSON reader) live in
[`read-projections.ts`](src/read-projections.ts), which imports nothing from Node.

### Rows: runs, one run, attention and agents (2.93)

Four more reads behind the same flag, installed under the same conditions. They list what the
overview counts.

```
dashboard.runs       params: { status?: DisplayStatus[]; cursor?; limit?; since? }
                     result: packet "runs"      — data: { runs: page of run rows }
dashboard.run        params: { runId; since? }
                     result: packet "run"       — data: { run: one run with its steps;
                               attention: the open asks of that run }
dashboard.attention  params: { cursor?; limit?; since? }
                     result: packet "attention" — data: { attention: page of items, with
                               the daemon's `waiting` count }
dashboard.agents     params: { since? }
                     result: packet "agents"    — data: { agents; sessions; liveSessions }
```

Each is the same packet envelope, with `schema.minor` 1, and each answers `{ unchanged: true }`
for `since` at its current revision. Every part of `data` carries a state as an overview
section does, under its own grant:

| Packet | Part | Grant | Rows come from the caller's own |
| --- | --- | --- | --- |
| `runs` | `runs` | `runs.read` | `runs.list`, with the same `status` filter, order and cursor |
| `run` | `run` | `runs.read` | `runs.get` |
| `run` | `attention` | `runs.read` | `inputs.list { runId }` |
| `attention` | `attention` | `runs.read` | `inputs.list`, then `runs.list { status: ["failed"] }` |
| `agents` | `agents` | `agents.read` | `agents.list` |
| `agents` | `sessions` | none | `hello.sessionSlots` |
| `agents` | `liveSessions` | `runs.read` | `runs.list` of running and waiting runs, then `runs.get` for those with an agent session |

The daemon makes those reads as the caller through the same guard, so a row is one the caller's
direct read returns and a count is never larger. A run outside the caller's scope, a run that
does not exist and a dry run all answer the one `RUN_NOT_FOUND` from `dashboard.run`; a caller
without `runs.read` gets `forbidden` for every id alike.

**What a row holds.** Status and structure only. A run row (`DashboardRunSchema`) has its id,
workflow, one of the eight statuses, its public title, when it was created, started and
finished, its last activity (`updatedAt`, `observedSeq`), where it is now (`currentStep`), its
parent run, and for a delegated run the delegating daemon's workspace, run and step
(`delegatedBy`). `dashboard.run` adds one row per step attempt: node, node type, attempt,
iteration, agent, times, what it waits on. An attention item says what waits (`gate`,
`permission` or `failure`), on which run, step and node, since when, whether it is `durable`
or `live`, and whether anything would take an answer. An agent row has its id, name, kind,
host, roles, health, last handshake and session use. A failure is `{ code }`, and `UNKNOWN`
when the recorded code is not a machine word. No row carries a launch variable, a prompt,
agent output, a tool call, an artifact or a reference to one, a gate's question or options, a
path, configuration, or an error's message; an item's `summary` is its run's title. `hostId`
beside an agent is present only when one of the caller's own reads names it: a caller without
`agents.read` sees the agent and not its host.

**Pages.** `dashboard.runs` lists newest created first, the order of `runs.list`; each row's
`updatedAt` is its last activity. `dashboard.attention` lists open asks longest waiting first,
then failed runs newest first; `waiting` is the daemon's count of the open asks and is on every
page. `limit` is 50 by default and 100 at most, and a reply is 256 KiB at most: a page that
stops at either says `truncated: true` and gives a `nextCursor`. A cursor is opaque, and good
for one daemon boot, one caller with the authority it has now, and one `status` filter. Any
other cursor answers `restartRequired: true` with no row: drop the cursors and read page one.
A list that is not paged (`run.attention`, `agents.agents`, `agents.liveSessions`, a run's
steps) says `complete` or `truncated`; a run with more than 100 step attempts keeps the latest.
`liveSessions` reads at most 25 runs whole in one packet and is a view of the caller's own runs,
not a census of agent processes.

**Not one snapshot.** A page, the `waiting` count beside it and the parts of one packet are
separate reads. A run that changes while they are taken is listed as one of them saw it, and a
run that left the page's `status` filter in that time is left out; the next packet corrects it.

**Revisions.** A row packet's revision covers what was asked (the filter, the cursor, the
limit, the run id), the rows and each part's state. It holds no clock. A status that changes
because time passed is a row field (a run whose lease lapsed turns `stale`, a live ask whose
turn is gone turns `expired`), so it moves the revision with no new event.

**Read limit.** Each credential may make 120 `dashboard.*` reads a minute, over all the methods
together, counted in memory per daemon process. Past it the answer is the error
`RATE_LIMITED` with `details: { retryable: true, retryAfterMs, limit: 120, windowMs: 60000 }`
and no read is made; the same call succeeds after `retryAfterMs`. One caller's refusals do not
touch another caller, or the refused caller's direct reads.

### Invalidations: `dashboard.watch` and `dashboard.invalidated` (2.94)

A caller that shows these packets asks to be told when one went stale, so it rereads then and
not on a timer. Behind the same flag, and only where the daemon can push: on `/socket`, with a
bearer credential. Over `/rpc` the method answers `NOT_SUPPORTED`.

```
dashboard.watch        params: {}
                       result: { collections: DashboardCollection[]; intervalMs }
dashboard.invalidated  notification params: { collection; runId?; daemon?; seq?; reason }
```

A connection holds one watch: asking again answers the same and starts no second one, and
closing the connection ends it. `collections` is what this daemon announces (every collection
but `fleet` on a daemon that reads no member) and `intervalMs` is 1000.

| `collection` | Reread | `runId` |
| --- | --- | --- |
| `overview` | `dashboard.overview` | never |
| `runs` | `dashboard.runs`; `dashboard.run` where that run is shown | the run that changed, with its `seq` |
| `attention` | `dashboard.attention`; `dashboard.run` where that run is shown | the run the ask is in |
| `agents` | `dashboard.agents` | never |
| `fleet` | `dashboard.fleet` (#2012); never sent by a standalone daemon | never |
| `session` | `dashboard.session`, then everything shown | never |

**It names what to reread and carries nothing of it.** The params are two closed words
(`collection`, `reason`), two ids (`runId`, and `daemon` for a hub's member) and one whole number
(`seq`). There is no title, status, text, count, time or subscription id, and a member the
contract does not name is dropped by `parseDashboardInvalidated`. `seq` is the run's own event
position, the `observedSeq` of its row, and comes only with a `runId`: a caller that holds the
run at that position or later rereads nothing. `reason` is `changed`, or on `session`
`grant-changed` or `overflow`; it is for logs and is never shown.

**Who is sent one.** The daemon derives invalidations from the notifications a `subscribe`
sends (`run.changed`, `step.changed`, `input.opened`, `input.answered`, `input.invalidated`,
`agent.changed`), and puts each to the same per-notification check as that subscriber would
get, for this caller, before the watch holds anything of it and again immediately before the
frame is written. So a change to a run reaches only a caller whose own reads show that run,
and that includes the `overview` and `agents` invalidations the run caused; an agent's health
reaches only a caller with `agents.read`. The caller's credential is read again before every
frame. A change the caller may not see changes nothing about its watch: it is not held or
counted for that caller, it sends no frame, and it cannot end the watch.

**How often.** At most one invalidation for one collection and one run in a second. A burst of
changes to one run is two: the first at once, the rest together when the second ends, carrying
the latest `seq`. `overview` and `agents` are sent at most once a second however many runs
caused them.

**What ends a watch.** A revoked or expired credential closes the connection (`4401`), as it
does for any socket. A credential whose permissions or scope changed, narrower or wider, gets
one `{ collection: "session", reason: "grant-changed" }` and nothing more, at its next frame or
on the connection's revalidation interval, whichever comes first. A watcher for which
more than 256 runs that it may see changed inside a second gets `{ collection: "session",
reason: "overflow" }` and nothing more, and so does one whose connection has stopped reading
what it is sent. Runs the caller may not see are never counted toward that. After either, the
caller rereads `dashboard.session` and what it shows, and calls `dashboard.watch` again.

**What it does not do.** Nothing is replayed: a caller that connects, reconnects or watches
again rereads. Nothing is sent because time passed: a run whose lease lapsed, a live ask whose
turn is gone and a host metric that turned stale are not events, so a caller that shows them
rereads on its own schedule, which `since` makes an `unchanged` answer. A caller that cannot
decode an invalidation rereads everything.

**Limits.** 16 watches for one credential and 128 for a daemon, counted in memory. Past either
the answer is the error `WATCH_LIMITED` with `details: { retryable: true, limit: "credential" |
"daemon" }` and no watch is started. A browser session's event stream counts against both, and
has a limit of its own, `"session"`: 4 streams. Before any caller is asked about a change, the
daemon holds it once for all of them, for at most 4096 runs at a time. A run that changes while
that is full is announced to nobody: no frame is sent for it and no watch ends, so no watch
shows that it happened. So a caller does not treat the stream as its only reason to reread: it
rereads on its own schedule too, as it does for what only the clock changes.

**A browser session reads it as an event stream, for the collections it can reread.** A page
signed in with the dashboard's cookie cannot open the socket, so the daemon offers it
`GET /dashboard/api/events` (`DASHBOARD_EVENTS_PATH`): a `text/event-stream` response, behind
the same gate as the dashboard's other API routes.

```
: open

event: dashboard.invalidated
data: {"collection":"overview","reason":"changed"}

: hb
```

Each event is named `dashboard.invalidated` and its one `data` line is the params above, with
the same checks and coalescing. A stream names only the collections its session can reread
through the methods a browser may call. Those are `dashboard.session`, `dashboard.overview`,
`dashboard.runs`, `dashboard.run`, `dashboard.attention`, `dashboard.agents` and
`dashboard.fleet`, so a stream names `session`, `overview`, `runs`, `attention`, `agents` and,
on a hub, `fleet` (only to a session whose scope there is unrestricted); a `runId` and `seq`
only for a run the session can see. An invalidation is a disclosure of its own, even of a name
or an id, so a collection is announced to a browser only once its read is one a browser may
call. The `session` events that end a stream, `overflow` included, are sent as on a socket. A comment arrives when the stream opens and at
least every 15 seconds (`DASHBOARD_EVENTS_HEARTBEAT_MS`); a page that reads nothing for a few of
those takes the stream as dropped. `dashboardEventDecoder()` reads the response text as it
arrives, cut anywhere, and answers `{ kind: "invalidated", params }` for an event of this
contract and `{ kind: "unreadable" }` for anything else (another event name, `data` that is not
JSON, params the contract refuses, an event over 4096 characters). There is no event id and no
`Last-Event-ID`: nothing is replayed. So a page rereads what it shows when the stream opens,
when it opens again after a drop, and on `unreadable`. The response ends, with nothing more
written, when the session or its credential ends; after a `session` event it ends too, and the
page rereads and asks again. A fifth stream on one session answers 429 with the `WATCH_LIMITED`
error and `limit: "session"`.

### A hub's members: `dashboard.fleet` (2.96)

A daemon whose configuration lists `dashboard.members` (ids from its own `remotes:`, at most 16)
is a hub: `dashboard.session` says `role: "hub"`, and it answers one more read. A standalone
daemon, or any daemon with the flag off, has no such method and does not list it.

```
dashboard.fleet      params: {}
                     result: packet "fleet" — data: { members: [{ id; name?; link: "ssh" | "tailnet";
                               state; reason?; lastHeardAt?; release?;
                               overview?: { asOf; revision; data } }] }
```

The hub reads each member's `dashboard.overview` with the read-only credential
`orrery remote enroll <id> --dashboard` issued, over the enrolled link: the member proves it is
the enrolled workspace before the credential is sent, and its authority is checked before every
read. It keeps each member's last overview in memory only and answers this read from that,
without reaching a member. `state` is how the member stands now:

| State | `overview` and `lastHeardAt` | Means |
| --- | --- | --- |
| `current` | yes | the last read succeeded, recently |
| `stale` | the last ones it gave | it has not answered since (`reason`: `unreachable`, `timed-out`, `busy`, `late`, ...) |
| `never` | none | not read since the hub started (`not-read-yet`, or why the first reads failed) |
| `refused` | none | its credential was refused, expired, is not enrolled, or now holds more than reads |
| `identity-changed` | none | the daemon behind the link is not the enrolled one; nothing was sent to it |
| `unsupported` | none, `release` when known | it serves no dashboard (`no-dashboard`) or another protocol major |
| `forbidden` | none | the caller's scope on the hub is restricted (`scope-restricted`) |

`reason` is a fixed word (`DASHBOARD_MEMBER_REASONS`), never an error's text, a host name or an
address. A member's overview carries its own `asOf` and `revision` and leaves out its `context`.
Only a caller whose scope on the hub is unrestricted sees members, and each part of a member's
overview only under the grant that part needs on the hub; any other part is `forbidden`. The hub
adds up nothing: a consumer that shows a total counts `current` members and says how many it
covers. The read counts against the caller's 120 `dashboard.*` reads a minute. While someone
reads the fleet, members are read every 5 seconds; otherwise every 60, with a 5 second deadline
per call and a backoff from 2 to 60 seconds after a failure. `dashboard.fleet` is not among the
methods a browser session may call.

"While someone watches" is counted, not guessed (2.97): it is while at least one `dashboard.watch`
is open on the hub that can hear `fleet` (a credential with an unrestricted scope, on the socket).
Reading the fleet without watching it does not speed the reads up.

### The files of a run: `dashboard.files` (2.197)

Only with the incubating flag `remote-files` on beside `daemon-dashboard` (#2547). A daemon that
answers it says `files: true` in its `session` packet; without that the page asks nothing.

```
dashboard.files      params: { runId; since?; daemon? }
                     result: packet "files" — data: { files: { items; completeness } }
```

The part `files` needs `artifacts.read`. Its rows are the run's deliverables, from the caller's own
`artifacts.list { runId }`, and the pictures and audio its agents returned (2.194), newest first, at
most 100. A run the caller may not see, one that does not exist and a dry run answer the one
`RUN_NOT_FOUND`. A row (`DashboardFileSchema` in [`dashboard-files.ts`](src/dashboard-files.ts)) has a
name, a type, a size, when it was made, its step and, for a deliverable, its version; `redacted` when
protected values were replaced in it; and either `file` or `omitted`, the sentence that says why the
file is not sent. It carries no path and no content. `revision` is opaque and changes when the bytes
this caller would be sent change, as when a value in a text becomes protected: a page then drops the
text it shows. Every row with `preview: "text"` has one.

Name, type, size and `omitted` are what `files.stat` answers the caller, for the newest files up to
64 MiB together. A file past that is listed as it was recorded, because describing one means reading
it whole; its address then has the last word, and a text there has no `preview`. What an agent returned and the daemon did not keep
(`mediaOmitted`) is not listed.

**The bytes are not RPC.** `GET /dashboard/api/files/<file>` answers them to a browser session, on
the daemon's own origin, with byte ranges: [Daemon security](../../docs/daemon-security.md) says who
is let through and with which headers. `file` is opaque and grants nothing. Only a deliverable and
what an agent returned have such an address; a file of the workspace has none.

With `daemon`, a hub relays the list as it does the other rows, and leaves out `file`, `preview` and
`revision`: a relay carries
one packet of at most 256 KiB, not a file. A member that does not answer `dashboard.files` makes the
part `unavailable` with `no-source`. A caller without `runs.read` and `artifacts.read` on the hub gets
`forbidden`, and the member is not asked.

### Reading one member's rows through a hub: `daemon` (2.97)

```
dashboard.runs       params: { status?; cursor?; limit?; since?; daemon? }
dashboard.run        params: { runId; since?; daemon? }
dashboard.attention  params: { cursor?; limit?; since?; daemon? }
dashboard.agents     params: { since?; daemon? }
                     result: the same packet, and with `daemon`:
                       member: { id; state: "current" | "unavailable" | "forbidden"; reason?; asOf? }
```

With `daemon` naming one of its members, a hub makes that read of that member, at once, over the
member's enrolled link, and only that read: it asks for the method the caller called, by its fixed
name, with the params it read from the request (`status`, `cursor`, `limit`, `runId`) and nothing
else. The answer is the hub's packet: the hub's `context` for this caller, the member's rows, and
`member` with the member's own `asOf`.

- **Who sees it.** As for `dashboard.fleet`: a caller whose scope on the hub is restricted gets
  every part `forbidden` and `member.state: "forbidden"` for any id, and nothing is asked of the
  member. Any other caller sees each part only under its grant on the hub, and a run's or a live
  session's host only with `agents.read` there.
- **The revision is the hub's**, per caller, over what that caller sees; `since` works as on the
  hub's own reads. A page's `nextCursor` is the hub's, sealed to this caller, this member and this
  filter; a cursor from another caller, member, filter or hub boot answers `restartRequired`.
- **When the member does not answer**, every part is `unavailable` and `member.state` is
  `unavailable` with the fleet's fixed word for why. A run the member does not have, or does not
  show the hub, is `RUN_NOT_FOUND` as on any daemon.
- **Refused**: `daemon` on a daemon that reads no members, or naming a member this hub does not
  read, is `NOT_SUPPORTED`. A browser session may name a member (#2013), under the same clamps. A
  daemon before 2.97 refuses the unknown param.
- It counts against the caller's 120 `dashboard.*` reads a minute, and a hub makes at most 4
  relayed reads at once (more answer `unavailable`/`busy`). Writes are never relayed, and a hub
  never relays to another hub's members.

### The owner's methods: status and browser sessions (2.98)

```
dashboard.status          params: {}
                          result: { served; listeners: [{ name: "main" | "tailnet-ingress" | "lan"; url; fingerprint? }];
                                    role: "standalone" | "hub"; sessions: { open; max };
                                    members: [{ id; name?; link; state; reason?; lastHeardAt? }] }
dashboard.sessions.list   params: {}
                          result: { sessions: [{ id; credentialId; principal; listener; remote?; createdAt;
                                                 lastSeenAt; idleExpiresAt; expiresAt; streams }] }
dashboard.sessions.revoke params: { id }
                          result: { id; revoked }
```

For the daemon's owner (#2017), not for a page: `dashboard.status` and `dashboard.sessions.list`
need `config.read`, and `dashboard.sessions.revoke` needs `config.write`, is audited as a mutation
and is absent on a daemon started `--read-only`. A `viewer` or `dashboard` credential holds
neither grant, and none of the three is among the methods a browser session may call, whatever
its credential holds. They answer no packet, so they are not in `DASHBOARD_METHODS`; they are
`DASHBOARD_OWNER_METHODS` in [`dashboard-sessions.ts`](src/dashboard-sessions.ts).

- **A session's `id`** is `ds_` and 96 random bits the daemon draws at sign-in, apart from the
  cookie: it says nothing about the cookie and cannot be turned into one. No answer carries a
  cookie, a token, or a hash of either. The audit log names a session by the same id.
- **The list** is the open sessions, the most recently used first, each with its credential read
  again: a session whose credential lapsed ends as it is listed. `remote` is the client address
  the listener saw at sign-in; `lastSeenAt` is its last request (an open event stream does not
  count); `idleExpiresAt` is when it ends unless used again (12 hours by default), never after
  `expiresAt` (7 days after sign-in, never past the credential's expiry).
- **A revoke** ends one session: its next request is refused, a read it has in flight is
  withheld, and its event streams end at once. The credential is untouched and still signs in.
  `revoked: false` says no open session has that id (it ended already, or never was), so asking
  twice is safe.
- **`dashboard.status`**: `served` is whether any listener carries the dashboard; each listener
  has the URL a browser opens (ending `/dashboard/`) and, on the local network listener (#2015),
  the SHA-256 fingerprint of the certificate it serves. A hub lists each member's state and fixed
  reason, as `dashboard.fleet` says them, and nothing it read of them.

A client reads `hello.methods` for them, not the minor. A daemon with the flag off lists none of
them.

### Approve-in-app sign-in (2.99)

```
POST /dashboard/api/signin       body: {}           answer: { code: "ABCD-EFGH"; expiresAt; pollMs }   + pre-session cookie
POST /dashboard/api/signin/wait  body: {}           answer: { state: "waiting"; expiresAt }
                                                          | { state: "approved"; session: { principal; credentialId; mode; listener;
                                                                                           permissions; expiresAt; idleExpiresAt } }
                                                                                            + session cookie, once
dashboard.signin.pending  params: {}                      result: { requests: [{ code; listener; remote?; createdAt; expiresAt }] }
dashboard.signin.approve  params: { code; preset?; expiresAt? } result: { approved: true; credentialId; principal; preset; expiresAt }
                                                                      | { approved: false }
dashboard.signin.deny     params: { code }                result: { denied }
```

A person signs in to the dashboard without pasting a credential (#2018). The page asks
`POST /dashboard/api/signin` (same cross-site checks as every dashboard data route) and shows
the code it gets; the daemon sets a pre-session cookie (`orrery-dash-pending`, or
`__Host-orrery-dash-pending` on an https listener; `HttpOnly`, `SameSite=Strict`, 5 minutes) that
names the request. The owner sees it with `dashboard.signin.pending` (`config.read`) or
`orrery dashboard pending`, and approves it with `dashboard.signin.approve` or
`orrery dashboard approve <code>`. The page's next `signin/wait` gets a session cookie and who
the session is.

- **What approval makes.** A fresh credential from a read-only preset (`dashboard`, or `viewer`
  if named) for a principal that names the browser (`browser-<listener>-<random>`), labelled with
  the listener and client address, ending in 7 days unless `expiresAt` says otherwise (at most
  30). Its token is discarded as it is issued: no answer, log line or audit record carries it,
  and the audit record of the approval names the credential id only. The session made from it
  is a session like any other: `dashboard.sessions.list` lists it, `dashboard.sessions.revoke`
  ends it, and revoking the credential (`orrery auth revoke`) ends it and stops it signing in.
- **Who may approve.** An approval hands a browser authority, so it is not an ordinary
  configuration write. The approver needs `permissions.grant` (the grant that confers standing
  authority, which only the owner preset holds) and `config.write`, an unrestricted scope, and
  every grant of the preset it issues: an approval never hands out what the approver lacks. All
  of it is read from the approver's credential as it is now, before the code is compared and
  again right before the credential is minted; refused at either point (`AUTH_FORBIDDEN`, or
  `AUTH_INVALID` for a credential revoked or expired meanwhile), nothing is issued, no wrong
  answer is counted and the request keeps waiting. The issued credential ends no later than the
  approver's own (the answer's `expiresAt` says when). A credential with `config.write` alone,
  such as the zero-touch setup's, can see and deny requests but not approve one.
  `dashboard.signin.deny` issues nothing and needs `config.write`.
- **Only the browser that asked.** The code names the request to the owner; only the
  pre-session cookie claims it. A browser that learned the code and asks `signin/wait` without
  that cookie, or with its own, gets nothing of the approval.
- **Limits.** A request lasts 5 minutes and is used once. At most 5 wait on one daemon, and a
  client address may ask 3 times a minute (12 for the whole daemon); past either the answer is
  `429` with `Retry-After`, decided before anything else is read. A code that matches no waiting
  request counts as a wrong answer against every one waiting, and a request is voided at the
  third. Codes are compared in constant time. An approval no browser claims in the request's
  5 minutes is revoked.
- **Ended requests** (denied, voided, expired, claimed, unknown) answer `signin/wait` with the
  same `401` a refused sign-in gets, and clear the pre-session cookie. `waiting` says nothing
  but when the request ends.
- **Where.** Only with the `daemon-dashboard` flag on, token authentication and a daemon that
  writes: on `--read-only`, or with the flag off, neither the routes nor the methods exist. None
  of the three methods is one a browser session may call, whatever its credential holds.
  `DASHBOARD_SIGNIN_METHODS` in [`dashboard-signin.ts`](src/dashboard-signin.ts).

As with 2.98, a client reads `hello.methods`, not the minor.

## Template authoring — `templates.*`

Eleven methods over the workspace's configured prompt templates. They are installed
when the daemon has configuration generations and a workspace identity, and the seven
writes (`variant`, `create`, `save`, `assign`, `publish`, `delete`, `rename`) only when it
is also writable; see the [inventory](#method-inventory) for grants. The first eight were
added within protocol 2.0, without a minor bump; `create` (2.33), `delete` (2.37) and
`rename` (2.41) came with the configuration block that reached main at 2.75 (see the top of
this page).
Every params object but `templates.get`'s names `target: { workspaceId, instanceId }`,
which must be `hello.identity`; another is `CONFIG_STALE` ("Template target changed.").

```ts
templates.get       {}                                    → TemplateCatalog
templates.history   { target; key }                       → { entries: { revision; at; generation? }[];
                                                              scope: "acknowledged-local-revisions" }
templates.validate  TemplateCandidate                     → { candidateRevision; errors; changes;
                                                              compatibility: "compatible" | "incompatible" | "unavailable" }
templates.preview   { target; expectedCatalogRevision; expectedConfigGeneration; id; pack?;
                      fixtures: { values; artifacts }; candidate? }
                                                          → { requestedId; resolvedId; fallback; partialIds; text }
templates.variant   { target; key; expectedSourceRevision; expectedCatalogRevision;
                      expectedConfigGeneration; pack }    → { key; text }
templates.create    { target; expectedCatalogRevision; expectedConfigGeneration; id; name;
                      from?: { key; expectedSourceRevision } }
                                                          → { key; path; text }   // 2.33
templates.save      { candidate: TemplateCandidate; candidateRevision }
                                                          → { status: "saved"; candidateRevision; snapshot: TemplateCatalog }
templates.publish   { target; expectedCatalogRevision; expectedConfigRevision;
                      expectedConfigGeneration; validateOnly? }
                                                          → ConfigApplyResult
templates.rename    { target; expectedCatalogRevision; expectedConfigGeneration; key;
                      expectedSourceRevision; newId; reviewToken?; validateOnly? }
                                                          → { renamed; id; newId; path; newPath; updates; unchecked;
                                                              drafts; reviewToken; apply?; snapshot }  // 2.41

TemplateCandidate: { target; key; expectedSourceRevision; expectedCatalogRevision;
                     expectedConfigGeneration; draftSequence; text }  // text at most 256 KiB
TemplateCatalog: { target; catalogRevision; contextRevision; configRevision; generation;
                   assets: { key; id; revision; version; requires; partials; usedBy; source }[];
                   assignments: { key; workflowId; nodeId; revision; templateId? }[];
                   workflows: { id; version }[]; errors: TemplateDiagnostic[];
                   createTarget?: { folder; covered; pattern? }; createRefused? }  // 2.33
```

Saving and activating stay apart, as `config.set` and `config.apply` do. `templates.save`
writes one exact reviewed source and activates nothing. `templates.publish` validates the
saved catalog and applies it as a new configuration generation, returning `config.apply`'s
result; generations already admitted keep their instructions. None of these methods chooses
the template a workflow step uses. `templates.assign`, which wrote the workflow file directly, was
removed in 2.192. In its place, edit the workflow's draft: `workflowDrafts.open`, then
`workflowDrafts.apply` with `{ op: "updateNode", id, set: { template }, unset: ["prompt"] }`,
then `review` and `publish`, which bumps the workflow's version and applies it. Every write is fenced by
the config, catalog, source and generation revisions it names, and a moved one is
`CONFIG_STALE`. An asset's `source` is `{ state: "available", text }` or
`{ state: "withheld" }`. Preview renders only the fixture values and artifact bodies it is
given. `templates.history` lists digests of acknowledged saves and activations, never old
bodies. The archived [template integration](../../docs/archive/implementation/m21-config-template-integration.md#production-contracts)
note has the contracts as first integrated.

**A new template (protocol 2.33, #1379).** `create` derives the source of a template that does
not exist yet and writes nothing: front matter with the `id` and `name` and a body skeleton, or
`from` a catalog source, a copy under the new id and name. Its file is `<folder>/<id>.md` under
the catalog's `createTarget.folder`. The result's `key` is held pending, like a pack variant's,
until `templates.save` with `expectedSourceRevision` the empty digest creates the file
exclusively; the saved source must keep the id, and the pending key lapses when the catalog or
generation moves. `create` is `CONFIG_INVALID` when the id is in the catalog, a file is at the
path, its folder does not exist (no folder is made) or is a symlink, or no configured
`templates` pattern takes the path, naming which and, for the last, the pattern to add. The catalog's `createTarget` says where a new template goes before asking.

**Renaming a template (protocol 2.41, #1606).** `rename` with `validateOnly` reviews changing
a saved template's id to `newId`: where its file is (`path`) and goes (`newPath`: `<newId>.md`
in the same templates folder when the file is named for its id, that folder already exists and
a configured `templates` pattern takes the path, else the same file; no folder is made), every
use it rewrites (`updates`: `workflow:step` for a step or decision-agent source that selects it,
`template:id` for a template that includes it, `text:workflow:step` for an include in a
workflow's own text), what could not be checked (`unchecked`, as for a delete), the workflows
whose unpublished `drafts` name it or cannot be read (named, never rewritten), and a
`reviewToken`. The rename names that token and is `CONFIG_STALE` when the catalog, generation or
any finding moved, and `CONFIG_INVALID` while anything is unchecked, the id is taken or the
same, a pack variant would be stranded or adopted, a file is at the new path, or a use cannot be
rewritten exactly (one shared through a YAML alias with other text). Under the configuration
writer lock it rewrites each workflow (comments kept, at its next version), each including
template (only the include changes) and the template's own `id`, moves the file and its
history, and applies one generation, putting every file back if activation is refused. Runs
already admitted keep the instructions their generation captured.

## Workflow drafts — `workflowDrafts.*`

Thirteen methods, the daemon half of the visual workflow editor (#180). They are installed
under the same conditions as the template methods, all but `workflowDrafts.get` and
`workflowDrafts.listNew` only on a writable daemon. Eight were added within protocol 2.0;
`dryRun` came in 2.9, and `create`, `listNew`, `deleteWorkflow` and `renameWorkflow` with
the configuration block (2.30, 2.39, 2.40; on main from 2.75). `workflowDrafts.dryRun`
simulates the caller's draft with fixtures and also needs `runs.start`. See
[schemas](src/workflow-drafts.ts) and [dry runs](src/dry-run.ts).

```ts
workflowDrafts.get      { workflowId }                              → { draft: WorkflowDraftView | null;
                                                                        layout; editable; reason? }
workflowDrafts.open     { workflowId }                              → WorkflowDraftView
workflowDrafts.apply    { workflowId; expectedRevision; ops }       → WorkflowDraftView  // 1–200 ops
workflowDrafts.undo     { workflowId; expectedRevision }            → WorkflowDraftView
workflowDrafts.redo     { workflowId; expectedRevision }            → WorkflowDraftView
workflowDrafts.review   { workflowId; expectedRevision }            → { revision; baseVersion; nextVersion;
                                                                        baseText; text; reviewToken }
workflowDrafts.publish  { workflowId; expectedRevision; reviewToken } → { workflowId; version;
                                                                          apply: ConfigApplyResult }
workflowDrafts.discard  { workflowId; expectedRevision }            → { discarded: true }
workflowDrafts.create   { workflowId; name; from? }                 → WorkflowDraftView  // 2.30
workflowDrafts.listNew  {}                                          → { target?; reason?; drafts;
                                                                        sources? } // 2.30, sources 2.182
                        // 2.31: from may be { kind: "starter"; starterId; text; templates }
                        // 2.182: from may be { kind: "run"; runId }
workflowDrafts.deleteWorkflow { workflowId; expectedSourceRevision?; validateOnly? }
                        → { deleted; path; sourceRevision; usedBy; unchecked; drafts; apply? } // 2.39
workflowDrafts.renameWorkflow { workflowId; newId; reviewToken?; validateOnly? }
                        → { renamed; path; newPath; updates; unchecked; drafts; reviewToken; apply? } // 2.40
```

**Editing never touches the live file.** A draft is the workflow's YAML, comments and all,
plus an undo history, kept beside the workflow in `.drafts/`. There is one draft per
workflow, owned by the principal who opened it: anyone else's `workflowDrafts.get` shows it
read-only (`owner.you: false`), and their writes are `CONFIG_INVALID`. Every method after
`open` names the draft `revision` it was made against, and a stale one, or a workflow file
that changed since the draft was taken, is `CONFIG_STALE`.

`apply` takes a batch of semantic operations (`addNode`, `insertNode`, `updateNode`,
`renameNode`, `changeType`, `removeNode`, `moveNode`, `addEdge`, `updateEdge`, `removeEdge`,
`setStart`, `setWorkflow`, and the layout-only `place`, `unpin` and `tidy`) that lands
whole, as one revision and one undo step, or not at all. A dragged position is layout
metadata, kept in `.layout/` once published and never in the workflow file. `review`
returns exactly the bytes `publish` would write, with a `reviewToken`; `publish` requires
that token, writes the file under the configuration writer lock, bumps its version and
applies a configuration generation, restoring the previous file if activation is refused.
Runs already started keep the version they began on. See
[workflow editing](../../docs/design/70-workflow-editing.md#drafts).

**A new workflow (protocol 2.30, #1373).** `create` makes a draft of a workflow that does not
exist yet, `from` a blank graph (start, one agent step, end; the agent is the first configured
one) or `{ kind: "workflow", workflowId }`, a copy under the new id and name. Its base is
empty, at version `0`, so the first publish is `v1`, and its view carries
`created: { path; covered; pattern? }`: where the file will be written, relative to the
configuration directory, and whether a configured `workflows` pattern registers it. The
draft lives in `.drafts/new/` under the configuration directory until it is published or
discarded. `create` is `CONFIG_INVALID` when the id is registered, already drafted or a file
is at the target path, naming which; `publish` creates the file exclusively and never
overwrites one, removes it again if activation refuses it, and is refused while the path is
not covered (`publishBlocked` names the pattern to add). `listNew` answers where a new
workflow would go (`target: { folder; covered; pattern? }`, absent with a `reason` for a
managed release) and every never-published draft, for the Workflows list.

**Starters (protocol 2.31, #1377).** `from` may also be
`{ kind: "starter", starterId, text, templates: [{ id, text }] }`: a standard workflow the
client ships, sent whole with the prompt templates it uses (at most 64), so a daemon that does
not ship the file can still take it. The workflow is renamed to the new id and name; each
template id must be a path of plain names. A template already registered, or whose file is
already in the workspace, is kept as it is and never replaced. The view's
`created.templates` lists each as `{ id; path; kept; covered }`, with `templatePattern` when
no configured `templates` pattern covers the ones to write. Validation counts the pending
templates as present; `publish` writes the new ones together with the workflow file, each with
an exclusive create, removes the ones it wrote if activation refuses them, and is refused
while a template it would write is not covered. The review token binds that plan, each template's path, whether
it is written or kept, and the bytes concerned, so a template that appears or changes after
review makes publish ask for a new review. The draft, its templates and history included, is
refused at create or edit when it would serialize past the bound the daemon reads drafts back
within.

**Saving a one-off run (protocol 2.182, #2446).** `from` may also be `{ kind: "run", runId }`: the
graph a one-off run (`RunSummaryView.oneOff`) recorded when it started, as an ordinary draft under
the new id and name, at version `0` and with no layout. Defaults the record filled in are left out
of the file, which is checked to load as the same graph. The run is not changed. The caller also
needs `runs.read` on that run, checked again just before the draft is written; a run they may not
read is `RUN_NOT_FOUND`. A run that is not one-off, one below a one-off included, is
`CONFIG_INVALID`. A daemon that takes this source lists `run` in `listNew`'s `sources`; one that
sends no `sources` does not take it. The coordinator's `create_workflow_draft` tool does not either.

**Deleting a workflow (protocol 2.39, #1378).** `deleteWorkflow` with `validateOnly` reviews
a published workflow's delete: the file's `path` and `sourceRevision`, what refers to it
(`usedBy`: `setting:program.workflow`, `setting:program.itemWorkflow`, and
`workflow:<id>:<node>` for a `subworkflow` step or a loop or parallel body or branch in another
workflow, inline graphs included), what could not be checked (`unchecked`: configured workflow
files that do not parse, and `workflow:<id>:<node>` for a `forEach.workflow` chosen at run time,
which may name it unless it is a quoted literal) and how many unpublished drafts of it exist
(`drafts`). The
delete names the reviewed `expectedSourceRevision`, and is `CONFIG_INVALID` while anything
refers to it, while any file is unchecked, while a draft exists, or while another file
registers the same id: it never leaves a reference dangling and never rewrites one. Under the
configuration writer lock it checks all of that again against the same file, removes the file
and its `.layout` sidecar, and applies a configuration generation without the workflow,
putting back the bytes that last check read if activation is refused. A workflow that was never published is discarded,
not deleted. Past runs keep reading the definition their store recorded when they started.

**Renaming a workflow (protocol 2.40, #1378).** `renameWorkflow` with `validateOnly` reviews
changing a published workflow's id to `newId`: where the file is (`path`) and goes
(`newPath`: `<newId>.yaml` beside it when the file is named for its id and a configured
`workflows` pattern registers that path, else the same file),
every reference it rewrites (`updates`, in a delete's `usedBy` shapes), what could not be
checked (`unchecked`, as for a delete), `drafts`, and a `reviewToken` over the workflow file,
every file it rewrites, the configuration revision and those findings. The rename names that
token and is `CONFIG_STALE` when anything it covers changed, and `CONFIG_INVALID` while
anything is unchecked, a draft exists, `newId` is registered or its path is taken, or a
reference cannot be rewritten (one shared through a YAML alias). Under the configuration
writer lock it rewrites each referring workflow (comments kept, at its next version), the
program settings in the configuration file, and the workflow's `id`, moves the file and its
`.layout` sidecar, and applies one generation, putting every file back if activation is refused.
The renamed workflow keeps its version; past runs keep the old id and read the definition their
store recorded.

## Agent-designed UI — `ui.*`

Behind the experimental flag `agent-ui` (#1963, an owner opt-in since #1978;
[ADR 0016](../../docs/adr/0016-agent-designed-ui.md)): a daemon with the flag off lists none of
these methods. An agent designs a view as a **view spec**: plain JSON that names components
from a fixed catalog and binds them to a fixed catalog of data sources. A spec carries no
code, markup, style, URL or image, and it is untrusted wherever it came from: every reader
runs `validateUiSpec` on it before using it.

| Module | What it holds |
| --- | --- |
| [`agent-ui-limits.ts`](src/agent-ui-limits.ts) | `UI_SPEC_VERSION` (1.1), `UI_LIMITS` (64 KiB, 200 nodes, depth 8, 16 bindings, 1000 drawn rows and the rest), the windows a count over time may cover with the bucket each is cut into (`UI_TIME_BUCKETS`), the text rules (`uiTextProblem`: NFC, trimmed, no control, bidirectional, zero-width or private-use characters) and `uiInertText` for drawing a string the rules were never applied to |
| [`agent-ui-catalog.ts`](src/agent-ui-catalog.ts) | `UI_COMPONENTS`: thirteen kinds (ten of spec 1.0, three of 1.1), each with strict props, whether it takes children and the data shapes it draws. `UI_DATA_SOURCES`: sixteen sources (twelve of 1.0, four of 1.1), each naming the read method and permission it goes through, strict params, and an allowlist of fields with their types |
| [`agent-ui-spec.ts`](src/agent-ui-spec.ts) | `UiViewSpecSchema` and `validateUiSpec(input, options?)`, which is pure, never throws, and answers `{ ok: true, spec, warnings }` or `{ ok: false, issues }`, each issue `{ path, code, message }` with a code from `UI_SPEC_ISSUE_CODES`. A reader takes any well-formed code from the wire (`UiSpecIssueSchema`; `uiSpecIssueCode` says whether this build knows it), so a later minor can add one. `uiDrawnRows` and `uiNodeDrawnRows` are the render budget: the rows a view, or one node, may draw |
| [`agent-ui-data.ts`](src/agent-ui-data.ts) | the shapes a binding's data arrives in (`rows`, `record`, `groups`) and the four states it can be in (`ok`, `forbidden`, `not-found`, `unavailable`), and the params and result of `ui.data.query` |
| [`agent-ui.ts`](src/agent-ui.ts) | the methods below |
| [`fixtures/agent-ui-v1/`](fixtures/agent-ui-v1/manifest.json) | valid, invalid, limit, newer-minor and hostile (`hostile/`: spoofing, parser and load) specs with the issue codes each must answer, canned data results (one over a store of hostile names), and a canned `ui.feedback.list` result (`feedback/`, with the comments whose anchor is gone from the spec named in the manifest); a second implementation of the validator or a renderer is tested against these |

**Spec 1.1** (#1976, protocol 2.145) added the kinds `timeline`, `workflow-graph` and `dependency-graph` and
the sources `runs.countByTime`, `plan.dependencies`, `workflow.nodes` and `workflow.edges`,
each marked `since: 1` in its catalog entry and listed in `UI_SPEC_MINORS`. A spec may use one
only when it says `spec.minor` 1: a spec that says 1.0 and names one is refused with
`spec-version`, so the minor a stored spec states is always true and a 1.0 reader meets a 1.1
kind only in a spec that told it to expect one. Nothing else about a spec changed.

- `runs.countByTime` answers one row a bucket: `start`, `end`, `total` and a count for each of
  the eight statuses. Its `window` is `P1D` (24 buckets of an hour), `P7D` or `P30D` (buckets
  of a day), ending at the end of the daemon's current clock hour; `by` is `created` (the
  default) or `finished`. A spec never chooses a bucket width, an axis or an instant. A bucket
  is counted in full or not answered: past the scan bound the answer is `truncated` and holds
  only the buckets that are whole.
- `workflow.nodes` and `workflow.edges` answer the top-level graph of one workflow as written
  on disk: a node's id, type and name, an edge's two ends. Never a node's configuration (a
  prompt, a question, vars), an edge's condition or label, or a nested graph.
- `plan.dependencies` answers one plan's dependencies as edges: both work items, what kind of
  target it is, the type, the stored status and the scheduler's live state. No rationale, no
  resolution, no decision or external key.
- A `timeline` draws a binding with time buckets; a `workflow-graph` takes a `nodes` and an
  `edges` binding of one workflow and optionally a `run.steps` binding to overlay; a
  `dependency-graph` takes `plan.items` and `plan.dependencies` of one plan. The validator
  checks each slot by the fields it needs (`UI_NEEDED_FIELDS`). A view holds at most four
  graphs.

A spec's `spec.major` must be 1. A reader given a higher `spec.minor` may pass
`{ newerMinor: "placeholder" }`: a well-formed node of a kind it does not know becomes a
`$placeholder` node, and a binding to a source it does not know is kept unresolved, so one
unknown component costs a placeholder and not the view. Authoring never does this: a save
refuses what this daemon's catalog does not hold.

### `ui.catalog` — what a view may be made of

```ts
params: {}
result: { spec; minors; limits; dataLimits; presentations; idKinds; shapes; windows; countField;
          components: { kind; since; summary; children; data?; props }[];
          sources: { id; since; summary; method; permission; params; shapes; refreshOn }[];
          example; asOf }
```

Added in **2.140** (#1965), under `ui.read`. The registries as data, with each props and
params schema as JSON Schema, and one example spec that validates. It is the same for every
caller and reads no store. `sources[].permission` says what a viewer needs for that source to
fill in; holding `ui.read` grants none of them.

### `ui.views.validate` — is this a spec

```ts
params: { spec }                       // any JSON; the validator decides
result: { valid: true; spec; warnings; asOf } | { valid: false; issues; asOf }
```

Added in **2.140** (#1965), under `ui.read`. Runs the validator a save runs and writes
nothing. An invalid spec is an answer, not an error: `issues` holds up to 50,
and `warnings` is advice (sentence case, no emoji) that refuses nothing. An issue's
`code` is one of `UI_SPEC_ISSUE_CODES` from this build; read it as an open word, because
a later minor may add one (a view that may draw more than 1000 rows is `too-many-rows`,
at `root`).

### `ui.views.*` — a person's own views

Added in **2.141** (#1967). A view is a spec somebody saved, kept by the daemon with its
revisions. It belongs to the principal whose credential saved it: no params name an owner, and
a view that is another principal's answers exactly as one that does not exist, on every
method. Present only on a token daemon, where a caller is a principal.

```ts
// ui.read
"ui.views.list"     params: { status?; pinned?; threadId? } result: { views: UiViewSummary[]; quotas; asOf }
"ui.views.get"      params: { viewId; revision? }          result: { view; revision: { number; digest; author; at; note?; addresses?; spec; issues? }; history; asOf }
// ui.propose; absent on --read-only
"ui.views.save"     params: { viewId?; expectedRevision?; spec; note?; addresses? }
                    result: { view; revision; created; warnings; asOf }
// ui.manage; absent on --read-only
"ui.views.activate" params: { viewId; revision }           result: { view; asOf }
"ui.views.pin"      params: { viewId }                     result: { view; asOf }
"ui.views.unpin"    params: { viewId }                     result: { view; asOf }
"ui.views.rename"   params: { viewId; title }              result: { view; asOf }
"ui.views.delete"   params: { viewId }                     result: { viewId; purged; remains; asOf }

UiViewSummary: { id; title; status: "draft" | "kept"; pinned; currentRevision; latestRevision;
                 latest: { author; at }; seq; createdAt; updatedAt; expiresAt?; openFeedback?; threadId? }
```

- **A view is a `draft` until its owner keeps it**, by activating a revision or pinning. A
  draft nobody kept is removed 14 days after it last changed; `expiresAt` says when.
- **`save` never changes what the person sees.** Without `viewId` it creates a draft whose
  first revision is current, titled by the spec's `title`. With `viewId` and
  `expectedRevision` (the view's latest, as the writer read it) it appends a revision, which
  waits as `latestRevision` until the person calls `activate`. The spec is validated by
  `validateUiSpec` first.
- **Proposing and keeping are different grants** (`UI_METHOD_GRANTS`; ADR 0016, "Authority").
  `ui.propose` reaches `save` and nothing else that writes. The five decisions need
  `ui.manage`. A credential issued with `ui.read` and `ui.propose` (an outside agent's, for the
  person's own principal) can add drafts and revisions to that person's views, and the guard
  answers `AUTH_FORBIDDEN` for every decision it tries, on any view id.
- **The author is recorded by the daemon from the call it verified**:
  `{ kind: "person", principal, credentialId }` when the credential holds `ui.manage` and the
  call came over HTTP or a socket, and `{ kind: "agent", principal, credentialId }` for every
  other save. `credentialId` is the public id of the credential the call was authenticated
  with. No params name an author, a surface or a route, and the strict params refuse a key
  that tries. Either way the revision does not become current by itself.
- **`get` answers the current revision's spec**, or the one `revision` names, with every
  revision the view still holds in `history` (no specs). The spec is validated again on the
  way out: `issues` is present when this daemon's validator no longer accepts it.
- **`delete` empties the view's journal** of its title, specs, notes and comments, and says
  where copies may remain (`backups`, `exported-copies`).
- **A revision may say which comments it addresses** (2.143): `addresses` on a save that adds a
  revision, feedback ids of open comments on that view. See `ui.feedback.*` below.
- **The daemon records how an agent's revision arrived** (2.144, #1973): `author.via`, with a
  `route` from `UI_VIEW_ROUTES`. `credential` is a call over HTTP or a socket on a credential
  that may propose and not manage. `coordinator` is the daemon's own coordinator gateway, and
  only that route carries a `threadId`: the thread whose hosted session made the call, taken
  from the gateway's session binding. All of it is output. `ui.views.save` takes no `via`,
  `surface`, `threadId` or `actionId`, from anyone, and refuses the call that sends one.
- **A view belongs to a thread only by that record.** A view whose newest gateway-saved
  revision came from a thread carries that `threadId` on its summary, and `ui.views.list`
  takes `threadId` to answer only those, still only the caller's own. A caller cannot put a
  view in a thread. The field says where a proposal came from; it is not a record of an
  approval, and nothing treats it as one.
- **An agent proposes through the operator tool registry** (2.144):
  [`operator-tools.ts`](src/operator-tools.ts) holds `get_ui_catalog`, `validate_ui_view`,
  `list_ui_views`, `get_ui_view` and `propose_ui_view` over the methods here. The last is
  `ui.views.save` as any caller sends it: its input, `UiProposeViewParamsSchema`, is the
  save's own fields, and no host adds a marker to the call. A host offers it only to a
  proposer's credential (`uiProposalOffered`: discovery lists `ui.views.save` and none of
  `UI_OWNER_ONLY_METHODS`), so a tool never proposes with the person's own authority. No tool
  calls the other `ui.*` methods (`UI_METHODS_WITHOUT_A_TOOL`): keeping, activating, pinning,
  renaming and deleting a view, commenting, and reading what a view shows stay a person's,
  and the daemon's guard refuses each to a proposer whether or not a tool exists. See
  [docs/mcp-operator.md](../../docs/mcp-operator.md#agent-designed-ui-tools-1973).
- **Bounds** (`UI_VIEW_QUOTAS`): 100 views and 20 drafts an owner, 50 revisions a view (past
  it the oldest that is neither current nor latest is dropped).

A refusal is the error `UI_VIEW_INVALID` with `details.reason` (`UI_VIEW_REFUSALS`):

| `reason` | When | Also in `details` |
| --- | --- | --- |
| `missing` | no such view for this caller: another principal's, a deleted one, an id never used | `viewId` |
| `spec` | the spec does not validate; nothing was written | `issues` |
| `revision-stale` | `expectedRevision` is not the view's latest | `viewId`, `latestRevision`, `currentRevision` |
| `revision-missing` | the view holds no such revision | `viewId`, `revision` |
| `quota` | the owner already holds 100 views or 20 drafts | `quota` (`views` or `drafts`), `limit` |
| `unchanged` | the call would change nothing | `viewId` |
| `feedback-missing` | 2.143: a save's `addresses` names a comment that is not an open comment of this view; nothing was written | `viewId`, `feedbackId` |

### `ui.feedback.*` — a person's comments on a view

```ts
// ui.read
"ui.feedback.list"    params: { viewId; open? }                     result: { view; feedback: UiViewFeedbackItem[]; asOf }
// ui.manage; absent on --read-only
"ui.feedback.add"     params: { viewId; revision; nodeId?; text }   result: { feedback; view; asOf }
"ui.feedback.resolve" params: { viewId; feedbackId }                result: { feedback; view; asOf }

UiViewFeedbackItem: { id; revision; nodeId?; text; author; at; addressedIn?; resolvedAt? }
```

Added in **2.143** (#1972), on a daemon that keeps views. A comment is the person's own words
about one of their own views, kept in that view's journal. Another principal's view answers
`missing` on all three, as on every view method.

- **A comment is anchored** to the revision it was written on (`revision`, which the view must
  hold) and optionally to one component of it (`nodeId`, a node id of that revision's spec; an
  id that names none is refused with `node-missing`). Without `nodeId` it is about the whole
  view. The daemon stores the anchor as written and never moves it: a client drawing another
  revision shows the comment on the node with the same id when that revision has one, and on
  the view as a whole when it does not. The revision a comment was written on may since have
  been dropped by the quota; the comment stays.
- **`text`** is 1 to 1000 characters under the spec's text rules (`uiText`): NFC, trimmed, at
  most eight lines broken with `\n`, and no control, bidirectional, zero-width or other
  invisible character (a variation selector included), so what an agent later reads is what
  the person saw. A client normalizes and trims before it sends; text that breaks a rule is
  refused as `PROTOCOL_MESSAGE` and nothing is written.
- **The author is the person, because only the person's own call writes one.** `add` and
  `resolve` need `ui.manage`, the grant a proposer never holds: a credential with `ui.read` and
  `ui.propose` lists a view's comments and is answered `AUTH_FORBIDDEN` for both writes, at the
  guard and again in the service, before the view is looked for. The daemon records
  `{ kind: "person", principal, credentialId }` from the call it verified; no params say who
  wrote a comment.
- **A proposer reads comments and nominates.** It may name open comments in a save's
  `addresses`. That is a claim the person checks, never a resolution.
- **`id`** is minted by the daemon (`vev_…`, the id of the journal event that recorded the
  comment). It is what `resolve` and a save's `addresses` name.
- **Open, addressed, resolved.** A comment is open until its owner calls `resolve`
  (`resolvedAt`). A revision that names it in `addresses` marks it `addressedIn` that revision
  (the latest one that named it) and leaves it open: the person looks at the revision and
  resolves the comment, or leaves it open for the next one. Nothing reopens a resolved comment.
- **`list`** answers oldest first: every comment the view holds, only the open ones
  (`open: true`), or only the resolved ones (`open: false`). `view` is the view's summary, so
  one call says where the view stands (`currentRevision`, `latestRevision`, `openFeedback`).
- **`openFeedback`** on every `UiViewSummary` counts the comments nobody resolved, addressed
  ones included. A daemon from 2.143 on always sends it.
- **`ui.changed`** is sent for a comment added or resolved, as for any change to the view.
- **Bounds** (`UI_VIEW_QUOTAS`): 200 comments a view, open and resolved together. Past it the
  oldest resolved one is dropped to make room, and when all 200 are open a new one is refused
  (`quota`). A revision addresses at most 50.

A refusal is `UI_VIEW_INVALID` with `details.reason` from `UI_FEEDBACK_REFUSALS`:

| `reason` | When | Also in `details` |
| --- | --- | --- |
| `missing` | no such view for this caller | `viewId` |
| `revision-missing` | `add`: the view holds no such revision | `viewId`, `revision` |
| `node-missing` | `add`: that revision's spec has no node with this id | `viewId`, `revision`, `nodeId` |
| `feedback-missing` | `resolve`: the view holds no such comment | `viewId`, `feedbackId` |
| `quota` | `add`: the view already holds 200 open comments | `viewId`, `quota: "feedback"`, `limit` |
| `unchanged` | `resolve`: the comment is already resolved | `viewId` |

### `ui.data.query` — what a view shows, for the person looking

```ts
params: { viewId; revision; bindings?: string[] }   // binding ids of that revision; all when absent
result: { viewId; revision; asOf;
          bindings: Record<string, UiBindingResult> }

UiBindingResult:
  | { state: "ok"; asOf; refreshOn: string[];
      rows?:   { fields; items: UiRow[]; total; truncated };
      record?: { fields; values: UiRow };
      groups?: { fields; key; items: UiRow[]; truncated } }
  | { state: "forbidden"; permission? }
  | { state: "not-found" }
  | { state: "unavailable" }
```

Added in **2.142** (#1968), under `ui.data.read`, on a daemon that keeps views (`--read-only`
included). It is the only way a binding becomes values.

- **Two boundaries.** The outer one is the method's own grant, `ui.data.read`: the viewer's
  authority, separate from `ui.read`. A credential that may read the catalog and specs and
  propose (`ui.read`, `ui.propose`: an agent's) is answered `AUTH_FORBIDDEN` here, before a
  view is looked up or anything is read, and so is any call through the coordinator's gateway.
  The inner one is each binding's own source, below.
- **The params name a view, a revision and binding ids, never a source or params.** Only a
  query that sits in a stored, validated revision of the caller's own view can run. Another
  principal's view answers `missing`, as on every view method.
- **Each binding is read as the caller.** The daemon calls the source's method
  (`sources[].method` in `ui.catalog`) through its own guarded method table with the caller's
  credential as it stands at that moment, so the permission, the run and plan scope and the
  list filters are those of the caller's own direct call. Holding `ui.data.read` reads nothing
  by itself, and nothing in a spec can widen what its viewer may read.
- **A binding answers on its own.** `forbidden` when the caller lacks the source's permission
  (`permission` names it), `not-found` for a run, plan or workflow the binding names that the
  caller cannot see (the same answer as one that does not exist), `unavailable` for a source
  this daemon does not know or a read that failed. The other bindings still answer.
- **Values are an allowlist of typed fields** (`fields`, from the source's catalog entry): ids
  with their object kind, statuses, times, durations, counts, machine text. No event text,
  agent output, artifact body, launch variable, error message, configuration or secret. Text
  the engine recorded is one line, without control or invisible characters, at most 200
  characters. Counts (`runs.countByStatus`, `runs.countByWorkflow`, the schedule's) count only
  what the caller's own list answers.
- **Bounds** (`UI_LIMITS`, `UI_DATA_LIMITS`): the binding's `limit`, at most 100 rows and
  64 KiB a binding, 256 KiB a result. Rows left out are said: `truncated: true`, and `total`
  is how many matched. A time window (`createdWithin: "P1D"`) is resolved against the
  daemon's clock, once a call (`asOf`).
- **`rows.subject`** (2.188, optional) is the one object every row belongs to, as
  `{ idKind, id }`: the run of `run.steps`, the workflow of `workflow.nodes`. A run also carries
  `workflowId`, the workflow it ran: node ids are unique only within one, so a client joins steps
  to nodes only where the two match. The daemon reads each id from the method's own result, never from the spec. No spec can name it, and a client that does
  not know its `idKind` ignores it.
- **`refreshOn`** names the notifications after which a client should ask again. There is no
  push of data and no cache between calls.
- **Rate limit**: 60 calls a minute a principal. Past it the error is `UI_RATE_LIMITED` with
  `details: { retryable: true, retryAfterMs, limit }`, and nothing was read.

A call that is refused whole is `UI_VIEW_INVALID` with `details.reason` from
`UI_DATA_QUERY_REFUSALS`: `missing`, `revision-missing`, `spec` (the stored spec no longer
validates on this daemon) or `binding-missing` (a binding id the revision does not declare,
in `details.binding`). A credential that stops being valid while a view is being answered
ends the call with the usual `AUTH_*` error.

## Evals — `evals.*`

Added in **2.174** (reads) and **2.175** (writes) (#2474), behind the incubating `evals` flag.
`evals.ts` has the schemas, and [ADR 0017](../../docs/adr/0017-evals.md) the design. A *suite* is a
file in the workspace's `evals/`; an *experiment* is one execution of it, and each of its *trials*
is an ordinary run, left out of the run lists (2.173).

**Seeing.** A caller sees a suite or an experiment when its scope has every workflow it runs, and,
with run scope `owned`, only an experiment it started. One it may not see answers as one that does
not exist. A suite that tests a prompt template by itself (#2472) has no workflow a scope could name, so
it takes a scope of every workflow. `evals.suites.list` pages by file and gives each suite its problems; a file that is no
suite, and a damaged experiment, are named only to a caller who may see everything.
`evals.experiments.list` pages from the newest, and a page can be short and still have a
`nextCursor`. `evals.experiments.get` answers the report, whose comparisons carry `text`: show those
words, since they say when nothing can be concluded. `evals.trials.list` pages in the order the
trials were planned, which never changes.

**Starting.** `evals.plan` writes nothing. It answers what would run: how many trials, each
variant's workflow version, and each model judge with its agent, its model and the artifacts it
would be sent. Starting is what allows that sending, so a client shows the judges first.
`evals.start` sends back `experimentId`, `suiteRevision`, `trials` and `planRevision` from the plan.
If any of them no longer holds it is refused with `REVISION_STALE`, `details.changed` names which,
and nothing was started. `planRevision` also covers the configuration itself: a judge can keep its
agent and model and still move to another host or account, so a plan from before a configuration was
applied, or from another start of the daemon, has to be looked at again. The same start sent again answers the experiment it made, so a client that
lost the answer repeats it.

**Running.** The daemon runs the experiment, not the connection. It goes on when every client is
gone, and the next daemon picks it up. Every trial is the run of whoever started the experiment, on
their credential as it is then: once it ends, the runs under way finish, no more start, and no judge
is sent anything. An
experiment this daemon is not running has `held`, with the reason, and goes on by itself when the
reason is gone; after `stopped`, when its `evals.start` is sent again. An experiment the command
line started stays the command line's.

**Stopping and grading.** `evals.cancel` waits a few seconds for the trials under way to stop. If
they take longer it answers `cancelling`, and `evals.changed` says when to look again. The cancel is
in the experiment's journal before the answer: no trial starts after it, and if the daemon stops
first, the next one stops what was running and ends the experiment.
Anybody who holds `runs.control` and may see the experiment can cancel it, whoever started it, as
with a run: stopping sends nothing to anyone and spends nothing more.
`evals.regrade` is for whoever started the experiment, since they were shown its judges and allowed
what those are sent; anybody else gets `AUTH_FORBIDDEN`. It takes finished trials of an ended experiment, each with the `round` it was read at,
and asks the experiment's judges again, which costs money. It is refused with `REVISION_STALE` if
one was graded since.

**Spending.** `spent` and every cost in the report add up what agents and judges reported and the
journal recorded. They are not a bill. A judge's reply that was on its way when the daemon stopped
can have been charged and be missing here, and that judge is asked again, and charged again, when the
experiment goes on. The suite's cost limit is checked against the recorded sum before each trial, so
it is not a hard cap either.

**Writing suites.** Added in **2.177** (#2476); `eval-suites.ts` has the schemas. A *document* is a
suite as its file says it, with no default filled in, and may be unfinished. `evals.suites.get`
answers one with the `revision` of the file's bytes. `evals.suites.check` says what is wrong with a
document, by the path of the field, and what the workflows it names take, ask and make, so a client
can check while a person types. `evals.suites.save` sends the whole document back with the revision
it was read at, or `null` to make a new file. The daemon changes only what differs, so comments,
order and layout stay; `REVISION_STALE` means someone else changed the file, and nothing was
written. A document that is a suite is saved even when it has problems that stop it from running,
which the answer's `view` lists, except that a value for a protected input is always refused.
`evals.cases.fromRun` gives a finished run as an item for a document's `cases`, with the inputs it
could not copy and why.

**Who.** The writes, `evals.plan` and the methods of 2.177 are a person's. The coordinator, a hook, a dashboard session, and a
credential that sees only the runs it started (the `client` preset: a bot, a trigger, another
daemon) get `AUTH_FORBIDDEN`, whatever they hold. A phone's credential reaches none of `evals.*`.

## Remaining capability and acceptance work

Request admission and direct launch are implemented with the boundaries above.
Structured configuration/launch authoring, actual-client acceptance and native beta
delivery retain their distinct gaps and owners in the
[capability ledger](../../docs/ROADMAP.md). Protocol implementation alone does not
establish deployed or native acceptance.
