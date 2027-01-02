# Daemon security: authentication and authorization

The daemon's HTTP `/rpc` endpoint and WebSocket `/socket` endpoint authenticate every caller
and authorize every operation, every resource and every pushed notification (#328). This page
is the reference for operators deploying the daemon and authors of clients that call it.
Current `orrery serve` wires the policy. The code is in
`packages/daemon/src/auth/`; each module's header explains its part.

Three checks are kept separate, and every call passes all three:

1. **Authentication** — which principal is calling. Decided by the transport from a bearer
   credential (or by the explicit loopback compatibility mode), before a body is read or a
   socket is accepted. HTTP authenticates again after body receipt, using current grants
   immediately before dispatch. A caller can never name its own principal.
2. **Operation authorization** — whether that principal holds the permission the method
   needs. Checked before the method's params are validated. Methods missing from the
   inventory are denied by default.
3. **Resource authorization** — which runs, workflows, artifacts and gates the call may see
   or touch. Checked before the method runs; lists are filtered and recounted.

## Modes

`startDaemon` refuses to start without an `auth` policy. No mode is the default.

| Mode                       | Who may call                                                   | Where allowed                                        |
| -------------------------- | -------------------------------------------------------------- | ---------------------------------------------------- |
| `token`                    | A holder of a valid bearer credential, within its grants.      | Loopback; or any address behind a trusted TLS proxy. |
| `loopback-unauthenticated` | Any local process, as the owner. The pre-#328 behavior.        | Loopback binds only. Refused anywhere else.          |

The unauthenticated mode is for compatibility while local supervisors migrate. It still
applies the loopback peer, `Host` and `Origin` checks below, so a web page cannot reach the
daemon through it. Do not use it on a machine where other users run untrusted processes.

## Credentials

A credential is an opaque bearer token of the form `orca1.<id>.<secret>`:

- `<id>` is 12 URL-safe characters. It is public. It names the credential in audit records
  and in `revoke`.
- `<secret>` is 256 random bits. The daemon stores only its SHA-256, in `credentials.json`
  (mode `0600`), so reading that file does not let anyone call the daemon.

Each credential records a **principal** (a stable name such as `local-owner` or `ci-bot`), a
list of **permissions**, a **resource scope**, its creation time, and optionally an expiry
and a revocation time.

| Lifecycle step | How                                                    | Effect                                                     |
| -------------- | ------------------------------------------------------ | ---------------------------------------------------------- |
| Provision      | `CredentialStore.issue({ principal, preset, ttlMs })`  | Returns the token once. It cannot be recovered later.      |
| Rotate         | `CredentialStore.rotate(id)`                           | New secret, same principal and grants. The old one is revoked. |
| Expire         | `expiresAt` / `ttlMs` at issue                         | Refused from that moment, just like a revoked credential.  |
| Revoke         | `CredentialStore.revoke(id)`                           | Refused on the next request, and open sockets close (below). |

From a shell, `orrery auth` performs the same steps on the workspace's `auth/` directory.
Only `issue` and `rotate` print a token, once; nothing else ever shows one.

| Step      | Command                                                                                                                                  |
| --------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| Provision | `orrery auth issue <principal> [--preset client] [--workflow-scope <id>]... [--runs-scope owned\|all] [--secret <id>@<host>\|'*']... [--mcp-server <id>@<host>\|'*']... [--skill <id>\|'*']... [--expires-at <ISO>] [--label <text>]` |
| Inspect   | `orrery auth list`: id, principal, `active`/`expired`/`revoked`, scope and expiry                                                          |
| Rotate    | `orrery auth rotate <id> [--expires-at <ISO>]`: keeps the current expiry unless given. The bootstrap credential rotates only by restarting `orrery serve`. |
| Revoke    | `orrery auth revoke <id>`                                                                                                                  |

Credential ids are twelve characters and never start with `-`. An id issued before 0.8.0 may
start with one; `rotate` and `revoke` accept it as typed, except an id that is exactly an
`orrery` option name (such as `--expires-at`), which needs a `--` before it:
`orrery auth revoke -- <id>`.

`--json` prints the same records as JSON. The CLI issues a preset's permissions and has no
flag for an arbitrary list; `CredentialStore.issue({ permissions })` is the only way to issue
one, and the restricted-scope rule below still applies to it.

Credential mutations (`issue`, `rotate`, `revoke`, `bootstrapLocalOwner`) return promises;
callers must await them. They use the store’s cross-process file lock across reload,
mutation and atomic persistence. Rotation publishes revocation and replacement together.
Bootstrap also publishes the matching token file before releasing the lock, so concurrent
starts cannot leave two live bootstrap credentials or a token from the wrong writer.
An interrupted bootstrap may leave an unusable token file; restart bootstrap to repair it.
The shared lock recovers a provably dead local holder; unknown holders fail closed.

The daemon re-reads `credentials.json` whenever the file changes. A credential issued or
revoked by another process, such as a CLI, takes effect without a restart. If the file is
damaged, every credential is refused until it is repaired, and a daemon will not start on a
damaged file.

### Local bootstrap

On startup the daemon issues a fresh `owner` credential for principal `local-owner`, revokes
the bootstrap credential from its previous start, and writes the token to
`<authDir>/local-client.token` with mode `0600`. A local client running as the same user
reads that file with `readLocalToken()` and sends the token. A process running as a
different user cannot read the file. That user boundary is what loopback alone never
enforced.

The replaced credential's record names the one that took its place (`succeededBy`). It gives the old
token nothing back: it is refused like any revoked one. It lets a coordinator watch or mandate that the
local owner set before a restart carry on under the credential they hold now, checked as that one
stands at each use. A bootstrap credential that somebody revoked or rotated names no successor, so what
was set under it ends with it. `orrery auth revoke <id>` on one that a restart already replaced takes its
successor's name off: what was set under it ends, and the credential in use stays as it is.

A client that gets `AUTH_INVALID` after the daemon restarts should re-read the token file
once before reporting an error. The rotation is working as intended.

`openAuthDirectory(dir)` creates the directory with mode `0700` and adds a `.gitignore`
containing `*`, so none of its contents is picked up by version control. The directory
holds:

| File                 | Contents                                                |
| -------------------- | ------------------------------------------------------- |
| `credentials.json`   | Credential records (secret hashes only).                |
| `ownership.json`     | Root run id to the principal that started it.           |
| `audit.jsonl`        | The security audit trail (below).                       |
| `local-client.token` | This start's local owner token. The only secret here.   |
| `devices.json`       | Enrolled mobile devices and pairings in progress (below). Only with the `mobile-companion` flag. |
| `device-push.json`   | Push addresses by enrollment. An address grants nothing. Only with the `mobile-companion` flag. |

### Agents and the auth directory

`orrery serve` keeps the auth directory at `<configDir>/auth`, and with no `workspace:`
configured the config directory is also every run's agent workspace. The same user boundary
that protects the token from other users does not protect it from a coding agent, which
runs as the same user. So every agent session refuses `auth/` outright (no read, no write),
treats the config, the permission sidecar and the store as read-only with the store's key
directories unreadable, and no permission rule can change that ([ADR 0009](adr/0009-permission-grants-in-a-workspace-sidecar.md),
2026‑10‑14).

That covers what an agent asks Orrery for: `session/request_permission` and the ACP
`fs/read_text_file` and `fs/write_text_file` requests. It does not cover an agent's own
tools, which read and write with the user's file permissions without asking Orrery. For a
hardened setup, keep the config directory out of every agent root (`workspace.root` set to
a sub-directory, or the `git-worktree` provider with `isolateRoots: true`), and for a hard
boundary run agents as a different user or in a sandbox that cannot reach the config
directory.

## Principals, permissions and scopes

A credential holds a list of these permissions, and optionally a `secrets` grant: `"*"` or
a list of `{ secret, provider, host, binding }` entries naming the secret references its principal's runs may use
(see [secret-use-authority.md](secret-use-authority.md)). `--secret` writes it and adds
`secrets.use`; `rotate` keeps it. Likewise an optional `capabilities` grant, `"*"` or a list
of `{ kind: "mcpServer", id, host, binding, definition }` and `{ kind: "skill", id, digest }`
entries naming the catalog MCP servers and skills its principal's runs may be given (#337);
`--mcp-server` and `--skill` write it and add `capabilities.use`.

| Permission           | Grants                                                                     |
| -------------------- | -------------------------------------------------------------------------- |
| `runs.read`          | Read runs, their events, open inputs and claims; run notifications.        |
| `artifacts.read`     | Artifact references, metadata and bodies; with the incubating `remote-files` flag on, what a run recorded as bytes (`files.stat`, `files.read` of an artifact or a recording, #2534). |
| `files.read`         | With `runs.read`: any file in the workspace of a run the principal may see (`files.stat`, `files.read` of a workspace ref, #2539; their names in `files.list`, #2544; incubating flag `remote-files`), far more than the artifacts a run chose to record. Not workspace-wide: a restricted principal may hold it for its own runs. Given with the owner, operator and client presets only while the flag is on, or by `--permission files.read`, which is refused with it off. Never in the viewer, dashboard or coordinator preset, and never a device's. A credential issued before does not gain it, by turning the flag on or by `rotate`: issue a new one. The desktop app does that for the credential it issued itself for a saved SSH profile ([#2540](daemon-connection.md#signing-in-again-for-workspace-files-2540)). A stored grant counts only while the flag is on. Kept in the record's separate `filePermissions`, so a release from before it reads the file and grants none. |
| `workflows.read`     | Workflow definitions; `workflows.changed`.                                 |
| `runs.start`         | Start runs and use installed operator launch preflight.                    |
| `runs.control`       | Resume and cancel runs.                                                    |
| `inputs.answer`      | Answer one open gate or permission ask, once.                              |
| `permissions.grant`  | Answer a permission ask with `always`, which writes a standing rule; save a plain-language rule (`permissions.saveJudgedRule`, with `config.write` and `config.read`); approve a dashboard sign-in, which issues a credential (`dashboard.signin.approve`, with `config.write` and every grant it issues); issue an app relay's coordinator credential (`coordinator.relay.credential`, with `config.write`, `coordinator.use` and every grant it issues; #1903). |
| `claims.release`     | Release a work-item claim.                                                 |
| `plan.read`          | The plan reads; `plan.changed`. Per plan for a plan-scoped principal.      |
| `plan.write`         | Waive dependencies, decide and reopen decisions, update risks. Per plan for a plan-scoped principal. |
| `agents.read`        | Agent health; `agent.changed`; `agents.detect`, which looks for a preset's or a configured agent's command on the daemon's machine without running one or returning its path (#1370). |
| `agents.ping`        | Spawn an agent to perform a handshake.                                     |
| `config.read`        | `config.get`, which returns the configuration **unredacted**; `config.changed`; `judge.status`; `remotes.list`; `remotes.binding`; `remotes.tailnetBinding`; with the `hooks` flag on, `hooks.list`, `hooks.get`, `hooks.deliveries.list` and `hooks.changed` (#1938, #1944). |
| `config.write`       | `config.set` (also requires `config.read`), `config.apply`, `remotes.enroll` (#1206).                               |
| `daemon.maintenance` | The update coordinator's admission control.                                |
| `secrets.use`        | The principal's runs may receive values for the references its `secrets` grant names (#336). |
| `capabilities.use`   | The principal's runs may be given the catalog MCP servers and skills its `capabilities` grant names (#337). |
| `secrets.read`       | Secret reference metadata (`secrets.list`, `secrets.check`), never a value. Workspace-wide. |
| `memory.read`        | Project memory reads: `memory.list`, `memory.get`, `memory.digest`, `memory.history`, `memory.changed` (#1395, #1397, #1403, #1407; experimental flag `project-memory`). Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `memoryPermissions` so a release from before it reads the file and grants no memory access. |
| `memory.write`       | Project memory writes: `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin`, `memory.forget`, `memory.accept`, `memory.reject`, `memory.undo`, `memory.declinePin` (#1395, #1397, #1403, #1404; experimental). Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `memoryPermissions` so a release from before it reads the file and grants no memory access. |
| `devices.manage`     | Pair, list, rename, revoke and set the policy of mobile devices: `devices.pairBegin`, `devices.pairConfirm`, `devices.list`, `devices.rename`, `devices.revoke`, `devices.setPolicy`, `devices.setMode` (#472, #476; experimental flag `mobile-companion`). Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `devicePermissions` so a release from before it reads the file and grants no device administration. |
| `coordinator.use`    | The coordinator: `coordinator.threads.list`, `coordinator.threads.get`, `coordinator.threads.open`, `coordinator.threads.close`, `coordinator.send`, `coordinator.cancelTurn`, `coordinator.stop`, `coordinator.tools.list`, `coordinator.tools.call`, `coordinator.actions.list`, `coordinator.actions.decide`, `coordinator.mandates.list`, `coordinator.mandates.revoke`, `coordinator.watches.cancel`, `coordinator.daemons.list`, `coordinator.relay.offer`, `coordinator.relay.result`, `coordinator.changed`, `coordinator.update` (#1880, #1885, #1894, #1895, #1898, #1903; experimental flag `coordinator`, #1908; `coordinator.daemons.list` lists linked daemons and `coordinator.relay.*` is offered only with the incubating `coordinator-remote` flag as well). Only the caller's own threads, sessions, turns and mandates. Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `coordinatorPermissions` so a release from before it reads the file and grants no coordinator access. |
| `triggers.read`      | Feedback trigger reads: `triggers.list`, `triggers.get`, `triggers.changed`, and the intake journal's `intake.list` and `intake.get` (#1852; experimental flag `feedback-triggers`). Ids, logins for display, object ids, digests, counts and reason codes; never reviewer text (except `intake.get` with `payload`, which also needs `artifacts.read`), a token, a secret id or a command line. Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `triggerPermissions` so a release from before it reads the file and grants no trigger access. |
| `triggers.manage`    | Feedback trigger mutations: `triggers.setEnabled` and `triggers.settleEffect` (#1852, #454; experimental). Stored like `triggers.read`. |
| `hooks.trust`        | Trusting and revoking hooks (#1934; experimental flag `hooks`): `orrery hooks trust`/`revoke` use the daemon's `hooks.trust`/`hooks.revoke` when it offers them and otherwise act as the workspace owner locally (#1945), and a trust names the definition and program digests the owner reviewed. `config.apply` never grants trust, whoever calls it. Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `hookPermissions` so a release from before it reads the file and grants nothing. With the flag on it is what `hooks.trust`, `hooks.revoke`, `hooks.test` and `hooks.deliveries.retry` need (protocol 2.132-2.134, #1944). Trust and revoke are audited as `operation` records whose target is the hook's reference and digests only (`ref`, `trustHash`, `programDigest`); a CLI act has transport `local`. |
| `peers.use`          | The principal's runs may collaborate as peers: their agent steps may join the collaboration groups a workflow names and exchange messages (#373; experimental flag `peer-collaboration`). Asked of the run owner's current credential at every registration and participant operation, so revoking it stops delivery: the next operation is refused and the participant is closed as `revoked`, its queued deliveries undeliverable. A refusal is audited as `peer.use`; admitted, refused and cancelled messages and revoked participants as `peer.mailbox`, with ids and codes only, never a body. Not workspace-wide: a restricted principal's own runs may hold it. Issued only while the flag is on: by the owner preset, by `orrery auth issue --peers` or `--permission peers.use`, or by any other `CredentialStore.issue`; each of them is refused with the flag off. A stored grant counts only while the flag is on; rotation copies it verbatim without making it live. Kept in the record's separate `peerPermissions`, so a release from before it reads the file and grants none. `peers.participate` is a separate grant (below). |
| `peers.participate` | The principal may itself be a participant in a collaboration scope (#1890, protocol 2.104; experimental flags `peer-collaboration` and `coordinator`): its coordinator threads may join a run's collaboration as it (`peers.join`), read and acknowledge their own inbox (`peers.inbox`, `peers.ack`) and send (`peers.send`). A participant is only ever a coordinator thread, bound to its owner: the daemon derives it from the verified caller and the thread its own coordinator path names, and refuses any thread that is not the caller's own open one as a missing participant. Joining and sending are approved coordinator actions, made with `via` and audited; the coordinator never answers a permission ask through it. Asked of the principal's current credential at every operation, with `runs.read` and visibility of the scope's root run, so revoking it refuses the next operation and closes the participant as `revoked`. Given by the owner preset and the `coordinator` preset while both flags are on, and refused at issue otherwise; a stored grant counts only while both are on, and rotation copies it verbatim. Kept in the record's separate `participatePermissions`, so a release from before it reads the file and grants none. A linked daemon's coordinator holding it reaches no peer method there: none is answered without that daemon's own coordinator thread. |
| `ui.read`            | Agent-designed UI reads: `ui.catalog`, `ui.views.validate`, `ui.views.list`, `ui.views.get`, `ui.changed`, `ui.feedback.list` (#1963, #1965, #1967, #1972; experimental flag `agent-ui`). Not workspace-wide: it covers the fixed registries and the caller's own views with the comments on them, and what a view shows is never read under this grant: resolving a view's data is `ui.data.read`. Given with the owner preset only while the flag is on, never with `client`, and stored in the record's separate `uiPermissions` so a release from before it reads the file and grants no view access. |
| `ui.propose`         | Agent-designed UI proposals: `ui.views.save` (#1967; experimental). Adds a draft or a revision to the caller's own views and never moves the revision a person sees. With `ui.read` it is everything a proposer holds: an outside agent is issued exactly these two for the person's own principal, and the guard then refuses it every `ui.manage` method, whether or not a tool for one exists. Given and stored as `ui.read` is. |
| `ui.manage`          | Agent-designed UI decisions: `ui.views.activate`, `ui.views.pin`, `ui.views.unpin`, `ui.views.rename`, `ui.views.delete`, `ui.feedback.add`, `ui.feedback.resolve` (#1967, #1972; experimental). The person's own authority over their views and their own words on them. A save or a comment is recorded as a person's only on a call whose credential holds this grant and that came over HTTP or a socket; every other save is recorded as an agent's, with the credential id it came through, and no request field says otherwise. Never issued to an agent. Given and stored as `ui.read` is. |
| `ui.data.read`       | Agent-designed UI data: `ui.data.query` (#1968; experimental). The viewer's own grant, checked at the outer method and separate from `ui.read`, so a credential that may read the catalog and specs and propose (an agent's) is refused a view's data with `AUTH_FORBIDDEN` before anything is read. It opens no data by itself: each binding is then resolved as the caller under the grant and scope its own source names. Never issued to an agent. Given and stored as `ui.read` is. |

`config.read` authorizes legacy unredacted editor bytes. Every `config.set` form,
including empty patch/structured edits and `validateOnly`, returns those bytes and
therefore requires both `config.write` and `config.read`. Discovery omits Save
without both grants, and refusal precedes parameter diagnostics. `config.apply`
retains `config.write` alone: its status/validation result does not include editor
bytes. Existing named presets retain their grants; custom write-only credentials
must acquire separately reviewed raw-read authority to use Save. The CLI still
does not offer arbitrary permission-list provisioning.

Raw reads recheck current authority after disk reads. Saves recheck under the
document's existing writer lock and after staging, immediately before replacement;
refusal removes the staged file. Apply rechecks after asset preparation and durable
candidate persistence, before activating the generation. Missing credentials remain
`AUTH_REQUIRED`; an already bound credential that becomes expired, revoked or
unavailable returns the same `AUTH_INVALID` as transport authentication. Reduced
grants return `AUTH_FORBIDDEN`. A lost acknowledgement after a successful replacement
still requires reading and reconciling the saved revision; this adds no automatic
retry or rollback of a committed write.

### Agent-designed UI: who may propose, who may keep

The four `ui.*` permissions (experimental flag `agent-ui`, [ADR 0016](adr/0016-agent-designed-ui.md))
divide two authorities. What a view is and what it may be made of are in
[AGENT-UI.md](AGENT-UI.md); the rows for each method are in the matrix below.

| Holds | Is | May call |
| --- | --- | --- |
| `ui.read`, `ui.propose` | A proposer: an agent | `ui.catalog`, `ui.views.validate`, `ui.views.list`, `ui.views.get`, `ui.feedback.list`, `ui.views.save`; receives `ui.changed` |
| those, and `ui.manage`, `ui.data.read` | The owner: the person's own clients | Those, and `ui.views.activate`, `ui.views.pin`, `ui.views.unpin`, `ui.views.rename`, `ui.views.delete`, `ui.feedback.add`, `ui.feedback.resolve`, `ui.data.query` |

- **Issued with the owner preset only while the flag is on**, and never with `client`. Issue a
  proposer's credential by name: `orrery auth issue <principal> --permission ui.read
  --permission ui.propose`.
- **Stored apart.** A record keeps them in `uiPermissions`, not `permissions`, so a release
  from before them reads the file and grants no view access. Unlike the memory, coordinator
  and trigger grants they are honoured on a restricted scope: they cover only the principal's
  own views, and what a view shows is read as its caller.
- **The legacy `ui.write` grants nothing.** A build from before #1967's review wrote `ui.write`
  for what is now `ui.propose`, `ui.manage` and `ui.data.read`. A name in `uiPermissions` that
  this build does not know is dropped when the record is read, and does not refuse the file.
  That fails closed: a record that held `ui.write` can change no view until it is issued
  again.
- **Authorship comes from the verified caller, never from a request**
  (`packages/daemon/src/ui/caller.ts`). The guard binds the principal, the credential and the
  transport to the invocation. A call is the owner's when its credential holds `ui.manage`
  and it did not come through the coordinator's gateway; every other call is a proposer's,
  whatever its principal holds. A proposer's save is recorded as an `agent`'s with the
  credential id and the route `credential` or `coordinator`.
- **A thread is bound only by the gateway.** A revision's `threadId` is read from
  `RequestMeta.coordinator.threadId`, which only the daemon's coordinator gateway sets. No
  `ui.*` params name a thread, and the `threadId` filter of `ui.views.list` selects among the
  caller's own views.
- **Checked twice.** The guard refuses a proposer every `ui.manage` method and `ui.data.query`
  with `AUTH_FORBIDDEN` and an audit record. Below it, the view service refuses a lifecycle
  change or a comment from a caller without owner authority, and `ui.data.query` refuses any
  call through the coordinator's gateway.
- **A view's data is read as the caller, with the credential read again.** Each binding of
  `ui.data.query` calls its source's method through the guarded table, on that credential as
  it stands at that moment. A credential revoked, expired or narrowed while a view is being
  answered stops reading at the next binding, and one that became invalid ends the whole call.
- **`--read-only`** lists the reads only: `ui.catalog`, `ui.views.validate`, `ui.views.list`,
  `ui.views.get`, `ui.data.query` and `ui.feedback.list`. It writes no view and removes no
  expired draft.
- **Where a caller is a principal.** `ui.catalog` and `ui.views.validate` are listed whenever
  the flag is on. The view, data and feedback methods are mounted only on a token daemon,
  because a view belongs to the credential's principal.

The coordinator's gateway reads views with `ui.read`, narrowed to the person, and proposes one
only as an approved action under `ui.propose` (#1974): the first proposal of a view in a thread
is a card, which covers later revisions of that view from that thread. It never holds
`ui.manage`, so it never keeps, pins, activates or deletes a view.

**One-off workflows (#2440; incubating flag `one-off-workflows`, which also needs `coordinator`).**
The coordinator may propose a workflow graph it wrote for one task. The person must hold
`config.read`, `config.write` and `runs.start`, asked of their current credential when the tool is
offered, at the approval and again at the start. Only an approved card starts one: no mandate covers it,
a watch's turn cannot propose it, and `runs.start` and `runs.admit` refuse a recorded one. The approval
covers the graph and Orrery's own reading of it, and nothing starts once any of that has changed. A graph
holds no command, plugin or code review step, hook, secret or session fork, but its agents act under
their own permission rules, and a published workflow it calls may hold those. The turn limit bounds agent
turns, not money: no spending cap covers every agent. Neither is a certified guard.

A **resource scope** limits which resources those permissions apply to:

- `workflows`: `"*"` or a list of root workflow ids. The principal may list, read and start
  only these workflows, and may see only runs whose root run belongs to one of them.
- `runs`: `"all"`, or `"owned"`, which limits the principal to runs it started itself and
  their descendants.
- `plans` (#366): `"*"` (the default, and what a record without the field means) or a list of
  plan ids or keys. The plan methods answer only for these plans.

A scope that is anything other than `{ workflows: "*", runs: "all" }` with every plan is
**restricted**. A restricted principal can never hold the workspace-wide permissions
(`permissions.grant`, `plan.*`, `agents.*`, `config.*`, `daemon.maintenance`, `secrets.read`).
Each of them would reveal or change something the scope hides: the plan links runs across
owners, agent health names claimed work, and the configuration lists everything. `issue`
rejects such a credential, and the permission check rejects it again at call time.

**Feedback trigger principals (#1852; experimental flag `feedback-triggers`, not a certified
guard).** Enrolling a repository (`orrery triggers enroll`) issues one restricted principal,
`feedback-trigger.<bindingId>`, holding exactly `runs.start`, `runs.read`, `artifacts.read` and
`runs.control`, scoped to the `address-feedback` workflow and its own runs. No token is kept for
it: only the daemon acts as it, in process, to admit and look up that binding's runs. Every
authorization step re-reads the binding (enabled, at the revision the batch was sealed under) and
the credential (exactly that grant); revoking the credential fails admission closed, and the
binding is suspended with `principal-revoked`. The source and publisher GitHub tokens are
`secrets:` entries with a purpose pin (`feedback-source`, `feedback-publisher`) and a destination,
never given to an agent. The daemon reads them for this principal only, at the moment of use, and
only while its credential carries the token grant (`feedbackSecrets`) that enrollment issues for
exactly the binding's two secrets as the catalog pins them then; a credential whose grant names any
other use is not the trigger's ([feedback-triggers.md](feedback-triggers.md)). The publisher may push only to
an enrolled pull request's own head branch with an exact expected-head lease, never force, never a
protected branch; it holds every push (`verify-provisional`) whose verify did not run on bound
inputs, and every push with no publish token for its remote (`publisher-secret-unavailable`). Git
gets that token only for the push, on a pipe to a one-shot credential helper, never on argv, in a
URL, in config on disk or in the environment ([feedback triggers](feedback-triggers.md)).

The one exception is a scope that names its plans. It may hold `plan.read` and `plan.write`,
and they apply to the plan methods below for those plans only:

- `plans.list` lists only the plans in scope. Every other plan method checks the plan it
  names, by id or key, before the model reads anything; a plan outside the scope gets the same
  `PLAN_NOT_FOUND` a plan that does not exist gets, whether it was named by id or by key.
- A visible plan's views leave out the ids of runs the principal could not read itself, which
  takes `runs.read` and the run in its run scope (so a principal without `runs.read`, plan-scoped
  or not, sees no run ids in a plan): `items.list` omits an item's `runId` and `claim`, `journal.list`
  removes `runId` fields from entries, origins and payloads and replaces the id in summaries
  with `(hidden run)`, and `schedule.explain` leaves out what a hidden run is waiting on. The
  plan's own structure (items, dependencies, risks, decisions) is shown in full; access is per
  plan, not per item. Entries and journal cursors are never dropped.
- `plan.changed` is delivered only for plans in scope.
- Nothing else accepts the plan grants from such a principal: request submission, starting a
  run linked to a request or work item, and the operator `requests` and `items` collections
  still need the workspace-wide grants.

`orrery auth issue --plan-scope <id or key>` (repeatable) issues such a credential and adds
`plan.read` and `plan.write`. It fits the `client` preset: the other presets carry
workspace-wide grants, which a plan-scoped credential cannot hold. A plan list does not narrow runs:
a principal with `runs: "all"` and every workflow still reads runs as an unrestricted one does,
but it holds no other workspace-wide grant.

A plan-scoped record keeps its plan grants in `planPermissions`, beside `scope.plans`, not in
`permissions`. A daemon from before #366 drops both fields, so after a rollback the credential
holds no plan grant at all rather than one over every plan; its other grants and every other
credential read as they did.

Presets are expanded into the record at issue time:

| Preset     | Permissions                                                                 | Scope                    |
| ---------- | --------------------------------------------------------------------------- | ------------------------ |
| `owner`    | All existing operator grants, including `host.telemetry.read` (#491). Grants every secret reference (`secrets: "*"`). `files.read` while `remote-files` is on (#2539). | Unrestricted.            |
| `operator` | Existing operator grants except `config.*`, `permissions.grant` and `daemon.maintenance`; excludes `host.telemetry.read`. `files.read` while `remote-files` is on (#2539). | Unrestricted.            |
| `viewer`   | `runs.read`, `artifacts.read`, `workflows.read`, `plan.read`, `agents.read`. | Unrestricted.            |
| `client`   | `runs.read`, `artifacts.read`, `workflows.read`, `runs.start`, `runs.control`, `inputs.answer`, `host.telemetry.read` (#490). `files.read` while `remote-files` is on (#2539). | `{ workflows: "*", runs: "owned" }`; narrow `workflows` at issue time. |
| `coordinator` | `runs.read`, `artifacts.read`, `workflows.read`, `plan.read`, `agents.read` (#1897; offered only with the incubating `coordinator-remote` flag, #1908: it is the coordinator's remote use). Read-only: no `runs.start`, `runs.control` or `inputs.answer` yet, and no configuration, standing-rule, secret, memory, maintenance, telemetry, plan-write, claim or agent-ping grant. | Unrestricted. |

The `coordinator` preset (#1897) is what another workspace's coordinator holds on this daemon when it
reaches it as a linked daemon. `orrery remote enroll <id> --coordinator` on that workspace has this
daemon's CLI issue it over the pinned ssh, for the principal `coordinator-<its workspace id>`, and
names each of the preset's permissions with `--permission`, so a release whose `coordinator` means
more still issues only these. It refuses, and has this daemon revoke, a credential this daemon reads
as anything but exactly the preset, a write grant above all. `--permission` may only narrow it; `--secret`, `--mcp-server`, `--skill`, `--judge-disclosure` and `--plan-scope` are refused
with it. Every permission it holds is one a release from before it knows by the same name, so a
rollback reads it as the same read-only grant. It is read-only because the coordinator's rules (an
approved action, bound by its argument digest; never a permission ask) are kept on the enrolling
side, and this daemon cannot check them yet: a plain `runs.start`, `runs.control` or `inputs.answer`
would let the holder start, control and answer anything here, whatever the other side promised.
The enrolling side routes its coordinator's tools here (#1899) through its own action gate, with the
target and this daemon's id bound into the approval, but proposes no change while this credential is
read-only. Write grants come in a follow-up, with a boundary this
daemon enforces itself and under a grant an older release cannot read as a plain write grant. The peer-collaboration workstream (#1853) reserved
`peers.participate` for this preset, and it carries it while both `peer-collaboration` and
`coordinator` are on (#1890), stored apart from `permissions` (`participatePermissions`), so an
older release reads the record as without it. Here it reaches nothing: every peer method a principal
participant uses is answered only for this daemon's own coordinator threads. Revoke it here with
`orrery auth revoke <id>`, or there with `orrery remote unenroll <id> --coordinator`; neither touches
a delegation credential for the same workspace. Enrollment issues it with an expiry (`--expires-at`, 90 days from
issue, #1898), proven on the answer, and replaces one with no recorded expiry or less than a week left.
That workspace's coordinator reads this daemon as a linked daemon (`coordinator.daemons.list`) only over
the pinned route and only after checking, on one connection, that this daemon names the enrolled
workspace and reads the credential as exactly the preset.

The `client` preset fits an adapter or a bot, including the MCP adapter (#327): it can
launch work, steer it and answer its gates, and it sees nothing else of the workspace. It
may read the daemon machine's advisory CPU, memory and disk (`operator.hostResources`).

Starting with `requestId` additionally requires `plan.read`; `workItemId` requires both
`plan.read` and `plan.write`, because execution reads these documents and can settle a plan
item. Restricted callers therefore cannot attach either link. Existing and guessed IDs
receive the same `AUTH_FORBIDDEN` before admission or document access.

## Device credentials

Experimental, behind the `mobile-companion` flag (#472), off by default. The owner turns it on
for one daemon with `experimental: { mobile-companion: true }` in `orrery.config.yaml`, or
`ORRERY_EXPERIMENTAL=mobile-companion`; `ORRERY_INCUBATING` no longer reaches it. The daemon logs
the flag's warning whenever it runs with it on, and Settings shows it before a change that turns
it on is saved. A phone reaches the daemon over HTTPS through the
[tailnet ingress](#tailnet-ingress-behind-tailscale-serve-linux), which needs the experimental
`tailnet-https` flag as well; the pairing endpoint is that ingress's `https://` name. With the
`mobile-companion` flag off no `devices.*` method is registered and the owner preset does not
include `devices.manage`. The fence described here
is not behind the flag: a device credential left in the file is fenced by any build that knows
the record fields.

A paired phone holds an ordinary credential with two extra record fields:

- `device: { enrollmentId, audience: "mobile" }` binds it to one enrollment.
- `mobilePermissions` lists its mobile grants: `mobile.pair` (the pairing credential only),
  `mobile.read`, and `mobile.command` (the device's own command grant, added and removed only
  by the owner's `devices.setPolicy`; see "Mobile commands"). `permissions` is empty.

Mobile grants are not permissions. No preset, no `--permission` flag and no method outside the
mobile table can name one, and a credential without `device` cannot hold one. A device
credential always expires, and holds no secret, capability or disclosure grant.

**The audience fence.** `MOBILE_OPERATIONS` in `auth/operations.ts` lists every method a device
credential may call and the mobile grant each needs. Today that is `devices.pairClaim` and
`devices.pairStatus` under `mobile.pair`, and the five reads of the mobile read facade and the
two push address methods (below) under `mobile.read`. The check runs first, before parameters are
read, on `/rpc`, on `/socket` and on the tailnet ingress listener:

- A device credential that names any other method gets `AUTH_FORBIDDEN`. That includes `hello`,
  `subscribe`, `agents.ping`, every `operator.*` method, and a method nothing answers.
- A credential that is not a device's gets `AUTH_FORBIDDEN` for a method in the mobile table.
- A device credential is sent no notification, and holds no permission in any check that asks
  for one, whatever its record lists.
- A device's credential is never counted among its principal's credentials when the daemon
  looks for a grant that principal holds (a secret, a capability, a disclosure).

`auth-device-fence.test.ts` walks every entry of the operation inventory with a device
credential over all three listeners and checks each denial.

**Rollback.** A daemon from before these fields drops `device`, `mobilePermissions` and
`devicePermissions` when it reads the file. It then sees a credential with no permissions,
which may call nothing that needs a grant, and an owner credential that cannot manage devices.
It never refuses the whole file over them. This is the `planPermissions` and
`memoryPermissions` precedent.

**The registry.** `auth/devices.json` records each enrollment: its id, the principal the device
acts as, the credential that speaks for it, the device's P-256 public key, label, platform,
app version, scope, policy and policy revision, and when it was created, last seen, expires and
was revoked. It also records pairings that have not finished. It holds no secret, and it grants
nothing: the credential is the authority, and revoking the credential ends the device's access
even if the registry cannot be written. The file is mode `0600`, replaced atomically, and
changed only under a cross-process lock, always taken before the credential store's.

Push addresses are kept apart in `auth/device-push.json`, so an address can never create or
restore an enrollment. Revoking a device deletes its entry. See
[Mobile attention alerts](#mobile-attention-alerts).

**Pairing.** All five steps are authenticated calls; there is no route that skips the
credential check.

1. A desktop holding `devices.manage` calls `devices.pairBegin` with a label, the `https`
   origin the phone will use, and optionally a narrower scope. The daemon issues a pairing
   credential whose only grant is `mobile.pair`, valid for ten minutes at most, and returns the
   payload the desktop shows as a QR code. At most five pairings are open at once. The QR code
   is that same one-time payload, pairing token included, drawn on screen and nowhere else, and
   only until it expires: treat the screen like the code, and do not let it be photographed or
   shared.
2. The phone creates a P-256 key and calls `devices.pairClaim` with the pairing token, its
   public key (SubjectPublicKeyInfo, DER) and a proof: an ECDSA P-256 SHA-256 signature over
   the pairing id, the workspace id and the endpoint. The daemon verifies it with `node:crypto`
   and accepts only the canonical encoding of a P-256 key. The claim is decided under the
   registry lock. A second claim (also a concurrent one), a claim for another workspace or a
   claim after expiry voids the pairing. Three claims with a bad key or proof void it too.
3. Both screens show six digits derived from SHA-256 over the key bytes, `|` and the pairing
   id. The desktop reads the code from `devices.list` and sends it in `devices.pairConfirm`.
   Someone who photographed the QR code and claimed with their own key produces a different
   code than the owner's phone shows. Three wrong codes void the pairing.
4. The phone polls `devices.pairStatus`. After confirmation the answer is `confirmed` and
   carries a challenge: a 256-bit nonce the daemon made, stored with the pairing, valid for
   sixty seconds and never past the pairing's expiry. No credential is in it.
5. The phone signs the delivery message with the key it claimed with and calls
   `devices.pairStatus` again with that `proof`. Exactly one such call issues and returns the
   device credential (`mobile.read`, thirty days) and revokes the pairing credential. No device
   credential exists before the owner confirms and the confirmed key answers.

**Delivery is bound to the confirmed key.** The pairing token is a bearer secret that was on a
screen, so holding it and the pairing id earns nothing by itself. The delivery proof is an
ECDSA P-256 SHA-256 signature over five lines: `orrery-pairing-delivery-v1`, the pairing id,
the enrollment id, the workspace id and the nonce. The daemon builds that text from its own
record of the pairing, never from what the caller sends, and verifies it against the key the
owner confirmed. So:

- A call with no proof is a poll. It gets the live challenge and never a credential. While a
  challenge is live (not expired, not spent) every poll returns that same nonce with its
  original expiry, so overlapping polls do not invalidate a proof the device is preparing. A
  poll makes a new nonce only when none is live. Polling is not counted as a failure.
- A proof by another key, a claim's signature, or a proof over another pairing, enrollment,
  workspace or nonce does not verify.
- A nonce is answered once. The first proof that arrives spends it, whether or not it holds,
  so a failed proof rotates the nonce: the next poll makes a new one. A replayed proof, a
  proof for a spent or expired nonce, and a proof sent before the owner confirmed all find
  nothing to answer. Repeating a poll never extends a nonce's sixty seconds.
- Each of these failures is counted and audited. The third voids the pairing: its credential
  is revoked and the owner begins a new one. The count is separate from the claim's and the
  confirmation's.
- A valid proof ends the pairing in the same registry transaction that issues the credential,
  so of two concurrent calls with the same proof one is refused.

The nonce is kept in `devices.json`. It is not a secret: it is sent to whoever holds the
pairing token, and only a signature by the confirmed key over it counts.

A voided or expired pairing is removed, its credential is revoked, and the owner begins a new
one. A phone is told only that the pairing was refused; the reason goes to the audit log.

**Revocation.** `devices.revoke`, or `orrery devices revoke <enrollmentId>` from the command
line, marks the enrollment, revokes its credential and deletes its push address. The command
needs no flag: with `mobile-companion` off it still revokes a device and cancels a pairing,
so access given while the flag was on can always be taken away. The next
request with that credential is refused, and its open sockets close with `4401` within the
revalidation interval, as for any revoked credential. The command works on the auth directory
itself, so a lost phone can be revoked while the daemon is stopped. `orrery auth revoke <id>`
on a device's credential has the same effect on access; the registry catches up the next time
it is read. `orrery devices list` shows every enrollment and pairing, and `orrery devices policy`
sets what one may do (see [Enabling commands](#mobile-commands)).

The registry and the credential store are two files, so each `devices.*` call first brings them
back in step: an expired pairing is removed, a device whose credential was revoked elsewhere is
marked revoked, and a live device credential that no enrollment or pairing names is revoked.
The last case is what a crash between issuing a credential and recording it leaves. Rotating a
device credential with `orrery auth rotate` also ends in it: the phone pairs again.

## Mobile read facade

Experimental, behind the `mobile-companion` flag (#472, protocol 2.121). An enrolled phone reads
the daemon through five methods: `mobile.session`, `mobile.runs`, `mobile.run`,
`mobile.attention` and `mobile.artifact`. Each answers one packet of the mobile read contract
(`packages/protocol/src/mobile.ts`). They are registered only when `orrery serve` runs with the
flag on, on a token daemon that has the operator read sources. Beside them a phone has
`mobile.watch` and `mobile.renew` (protocol 2.122), described under
[Mobile feed, renewal and rate limits](#mobile-feed-renewal-and-rate-limits), and
`mobile.pushRegister` and `mobile.pushUnregister` (protocol 2.123), described under
[Mobile attention alerts](#mobile-attention-alerts), the four command methods (protocol
2.124), described under [Mobile commands](#mobile-commands), and, with the `remote-files` flag on
as well, `mobile.fileStat` and `mobile.filePiece` (protocol 2.198), described under
[Files of a run](#files-of-a-run-on-a-phone), and nothing else.

**Who may call.** Only a device credential holding `mobile.read`. The facade then re-reads the
credential and the device registry: the credential must be live, and its enrollment must be on
record, not revoked, and name that credential. A device credential that no enrollment names
gets `AUTH_FORBIDDEN`. This is decided before the parameters are read.

**What it may see.** The credential's own resource scope, by the same root rule as every other
check. A run outside the scope answers `RUN_NOT_FOUND`, exactly as a run that does not exist.
An artifact is served only under the run it belongs to: an artifact of another run, in scope or
not, answers `ARTIFACT_MISSING`, exactly as an artifact that does not exist.

**Rechecks.** Authority is checked again after each await and once more before the reply is
sent. If the credential or the enrollment was revoked, or the scope or policy changed, while a
read was in progress, the whole reply is refused.

**What a packet holds.** The facade is a field allowlist, not a proxy. It builds each packet
from identifiers, statuses and times, and then validates it with the contract's own schema,
which drops any field the contract does not name. A phone is never sent:

- launch variables, prompts, configuration or secrets;
- agent output, tool arguments or tool results (with `remote-files` on, the pictures and recordings
  among them are files: see [Files of a run](#files-of-a-run-on-a-phone));
- paths, host names or agent ids;
- a gate's question, options, context or answer;
- work item and request titles (a run's title is its workflow id);
- error text. A failed step or run is a status.

An attention item's summary is one fixed sentence per source. `waiting` is the same count
`inputs.list` gives a desktop with the same scope. A failed root run is listed as a `failure`
item and is not counted. An agent's question is listed under the source `question`, which a
phone shows as a row that says to open the desktop.

**Artifact text.** A body is sent only for `text/plain`, `text/markdown` and `text/x-markdown`
artifacts that a step produced, read through the same protected reader as `artifacts.get`, and
cut to 16 KiB at a character boundary with `truncated: true`. Everything else is a state with
no text: `binary` for a type that is not text, `redacted` for other text types and for a body in
which the reader replaced a protected value, and `tooLarge` past the reader's limit.

**Errors.** A read fails with a fixed code, one fixed message per code, and `details` of
exactly `{ retryable }`. Nothing thrown inside the daemon is forwarded.

| Code | Retryable | Meaning | A phone holds it as |
| --- | --- | --- | --- |
| `AUTH_REQUIRED`, `AUTH_INVALID` | no | the credential is missing, unknown, revoked or expired | `REVOKED` |
| `AUTH_FORBIDDEN` | no | this credential may not make this read | `DENIED` |
| `PROTOCOL_MESSAGE` | no | the parameters were refused; none are echoed | malformed request |
| `RUN_NOT_FOUND` | no | no such run, or one outside the scope | not found |
| `ARTIFACT_MISSING` | no | no such artifact under that run, or outside the scope | not found |
| `MOBILE_UNAVAILABLE` | yes | the read could not be answered now | `UNAVAILABLE` |
| `MOBILE_RATE_LIMITED` | yes | this enrollment asked too often; wait, then ask again | `UNAVAILABLE` |

The three `AUTH_*` errors carry no `details`, so they are the same bytes the transport and the
guard send. Two refusals come from around the facade and keep their own words: a frame that is
not a protocol message, and `RUN_STATE` while the daemon shuts down.

**Last seen.** A successful read moves the enrollment's `lastSeenAt`, at most once a minute. A
revoked enrollment is never written. Reads are not audited one by one; every denial is.

**Mode.** A session always reports `mode: "read-only"`, the only value schema major 1 has, so
a reader built before commands stays correct. From schema minor 1 (protocol 2.124) it also
carries `policy: { mode }` as the owner set it, and lists the `commands` capability beside
`runs`, `attention`, `artifact` and `watch` only when that mode is `commands` and the daemon
serves commands. See [Mobile commands](#mobile-commands).

`mobile-facade.test.ts` holds this: packets against the shared fixtures, planted secrets that
must not appear in any reply, artifact substitution, revocation during a read, and a device
holding `mobile.read` walked over every operation on `/rpc`, `/socket` and the ingress listener.

### Files of a run on a phone

Incubating, behind the `mobile-companion` and `remote-files` flags together (#2548, protocol 2.198).
With either off, `mobile.fileStat` and `mobile.filePiece` do not exist, a session does not list the
`files` and `fileBodies` capabilities, and no packet names a file.

**Names.** `mobile.run` and `mobile.attention` name the files that belong to what they show: name,
type, size and the step that made each. A run lists what its steps recorded and its agents returned.
A gate lists the artifacts its step had in hand. A permission ask lists what the asking step has made
so far. Files are matched by the ids in the run's log and by nothing else, so a picture an agent
returned in an earlier step is listed on the run and not on the gate after it. A name is what an agent
wrote: it has no folders, and the run's protected values are replaced in it. An alert never carries
one.

**Bytes.** Only with the owner's grant for this enrollment, `artifactBodies: "allowlisted"`, which
until 2.198 was the grant for artifact text alone: **an enrollment that already has it can fetch
pictures, sounds, videos and PDFs once a daemon runs with both flags on.** Without it, a phone is told
a file's name, type and size and gets no content hash, and `mobile.filePiece` answers
`AUTH_FORBIDDEN`. With it, bytes are sent only for the types in `MOBILE_FILE_TYPES`, which the daemon
holds to the file's first bytes. Text still comes only through `mobile.artifact`.

**Which files.** An artifact a step produced, or a media item of a run. The contract lists these two
kinds itself: a kind `files.stat` serves and this list does not have is refused `PROTOCOL_MESSAGE`.

**The same read as everywhere else.** Bytes, redaction, omission and types come from the reader behind
`files.stat` and `files.read`. A file that reader would send nobody is a fixed state, `protected`,
`gone` or `tooLarge`, without its sentence. Each piece names the hash of the version it belongs to.
For every piece the daemon asks again whether the credential and the enrollment are live, whether the
grant is there and whether the run is in the device's scope, before the read and after it, so
revoking a phone ends its download at the next piece.

**Errors** are the ones above. A file that does not exist, a file of a run outside the scope and a
piece of a version that is not the current one all answer `ARTIFACT_MISSING`.

**On the phone.** `apps/ios/README.md` says how the iPhone app checks, keeps and removes files.

`mobile-files.test.ts` holds this section, and `mobile-files-contract.test.ts` the shared fixtures.

## Mobile feed, renewal and rate limits

Experimental, behind the same flag (#472, protocol 2.122). All three are for a device credential
holding `mobile.read` and nobody else.

### `mobile.watch` and `mobile.invalidated`

`subscribe` stays refused to a device. A device has its own feed instead:

- `mobile.watch {}` is answered only on `/socket`. Over `/rpc` it is refused with
  `PROTOCOL_MESSAGE`, because there is nowhere to push to. It answers `{ instanceId }`, this
  boot of the daemon, the same value every packet's `context` names.
- **Watch, then snapshot.** The feed is attached before the call is answered, and it replays
  nothing. A change made after the answer is followed by an invalidation, so a phone that
  watches first and reads second misses nothing.
- **One feed per connection.** A second `mobile.watch` on the same socket answers the same and
  starts nothing.
- **What is sent.** Only `mobile.invalidated { collection, runId?, seq?, reason }`: a
  collection to reread (`runs`, `attention` or `session`), the run, and that run's event
  position. No status, step, question, answer, error or event is ever in it. `reason` is one
  of `changed`, `live-expired` and `policy`.
- **Where it comes from.** Each invalidation is derived from one of the existing run
  notifications. A run's or a step's status invalidates `runs`. A run's status also invalidates
  `attention`. An input opened, answered or expired invalidates `attention`. An artifact event
  invalidates `runs`. Agent output invalidates nothing, because none of it is in a mobile
  packet, so a run's `observedSeq` can trail its log while an agent is only talking.
- **A bounded intake the device never sees.** A change waits for its check in an intake of at
  most 1024 collection-and-run entries, folded per run. Nothing in it has passed the device's
  check, so an entry past the bound is dropped with no frame, no `session` resync and no end of
  the feed. A flood of runs a run-scoped device may not read therefore changes nothing it can
  observe; what a full intake costs is the change itself. Only admitted work counts toward a
  bound the device can see (the whole-collection fold below).
- **Authorized one by one.** Each notification passes the Authorizer's per-notification check
  for a device (`allowsMobileInvalidation`): the device holds `mobile.read` and the run is
  within its own scope. A run outside the scope produces no frame, no held state, no timer and
  no read of the device's authority, so it cannot move when a `policy` resync or a close
  happens either.
- **Rechecked once admitted.** The device's authority is read again once a change passes that
  check, and again before a held invalidation is sent; a held follow-up waits for its recheck
  in its own lane, so a full intake never drops it. If the run left the scope in between, the
  invalidation is dropped. If the device's scope, policy or credential expiry moved, the one
  being decided is dropped and the device is sent `{ collection: "session", reason: "policy" }`.
- **Coalesced.** At most one invalidation per collection and run per second. The first is sent
  at once. What arrives within the second is folded into one more, sent when the second is up,
  with the highest position seen. Past 256 admitted runs moving at once in one collection, the
  rest fold into one invalidation of the whole collection, with no `runId`.

The socket closes, and the feed with it, in these cases:

| Close code | Reason | When |
| --- | --- | --- |
| 4401 | `AUTH_INVALID` | the credential was revoked, rotated by a renewal, or expired, as for every socket |
| 4403 | `AUTH_FORBIDDEN` | the credential is live but the device may no longer read: its enrollment was revoked or re-keyed, or it lost `mobile.read` |
| 4409 | `MOBILE_SUPERSEDED` | a newer socket of the same enrollment connected |
| 1011 | `MOBILE_UNAVAILABLE` | a change could not be authorized, so the feed can no longer promise to announce everything |

The feed is checked on every change and on the socket's revalidation timer (`revalidateMs`),
so an idle feed closes too. After any close the phone reconnects, watches and rereads.

**One socket per enrollment.** An enrollment holds one `/socket` connection at a time, whether
or not it watches. The decision is that the newer connection wins and the older one is closed
with 4409. Refusing the newer one instead would lock a phone out behind a connection it had
already lost to a network change, until that connection timed out. `/rpc` calls are not
connections and are held only to the rate limits.

### `mobile.renew`

A device credential lasts 30 days and slides: each renewal gives 30 days from that moment. A
phone renews when it is foregrounded past half that. An expired credential cannot renew, and
the phone pairs again.

Renewal follows the pairing delivery proof:

1. `mobile.renew {}` answers `{ state: "challenge", enrollmentId, credentialId, challenge:
   { nonce, expiresAt } }`. The nonce is stored with the enrollment, is good for sixty seconds
   and one answer, and replaces any nonce before it. The bearer token alone gets no further.
2. The phone signs `mobileRenewProofMessage` (`packages/protocol/src/mobile.ts`) with its
   enrolled device key: a fixed first line, then the enrollment, the workspace, the credential
   being replaced and the nonce.
3. `mobile.renew { proof }` spends the nonce, whether or not the proof holds. If the signature
   verifies against the key in the registry, the credential is rotated with `CredentialStore`'s
   `rotate` inside the registry transaction: a new secret for the same principal, scope and
   grants, and the old credential revoked. The answer is `{ state: "renewed", credential }`
   with the new token, delivered once.

What follows from that:

- A copied bearer token without the device key cannot renew itself. It can ask for challenges
  and can answer none.
- A proof is good for one nonce, one credential and one enrollment. Replaying it after a
  renewal fails twice over: the nonce is spent and the credential id it signed is gone.
- Neither pairing signature is a renewal proof: the first line differs.
- Every socket the old credential opened closes with 4401. The phone reconnects with the new
  token.
- A failed proof answers `AUTH_FORBIDDEN` and nothing more. The reason (`renew-no-challenge`,
  `renew-challenge-expired`, `renew-proof`) is in the audit log. Failures do not revoke the
  enrollment, so a copied token cannot be used to end the phone's access.
- If the daemon stops between rotating the credential and recording it, the reconciliation
  under [Device credentials](#device-credentials) revokes both, and the phone pairs again.

### Rate limits

The daemon has no general request limiter. The mobile facade has one, in memory, keyed by
enrollment. Each limit is a token bucket of that size that refills evenly over a minute.

| Bucket | Size | Spent by |
| --- | --- | --- |
| reads | 120 a minute | every `mobile.*` read, and `mobile.watch` |
| artifact reads | 20 a minute | `mobile.artifact` and `mobile.fileStat`, which also spend a read, and a `mobile.filePiece` for which the daemon has to prepare the file |
| file pieces | 120 a minute | `mobile.filePiece`, and nothing else |
| renewals | 6 a minute | `mobile.renew`, with or without a proof |

A call past a limit answers `MOBILE_RATE_LIMITED` with `{ retryable: true }`. That is decided
after the daemon knows who is asking and before the parameters are read or anything is looked
up, so a refused call costs one map lookup. It spends nothing: an artifact read refused by the
artifact bucket does not use up a read. (The one exception: a file piece that also needs an
artifact read and is refused it, just before the file would be prepared, has spent its piece.) The buckets are keyed by enrollment and not by
credential, so a renewal refills nothing. A restart forgets them. A rate-limited call is not a
denial and is not audited.

A piece is at most 256 KiB, so a 25 MiB file is 100 pieces. They fit in one full bucket of their own;
a longer file goes on at two pieces, 512 KiB, a second. A download therefore takes nothing from the
other reads, and none of their limits was raised for it. Before the daemon sends any of a file it
reads, searches and hashes all of it, and that is what the artifact bucket bounds: describing a file
spends one, and so does each piece for which the daemon has to do that work. The result is held for
everybody, 256 MiB at most, so a piece of a held file spends none, and a file that another one pushed
out is paid for again by the phone that asks for it. Neither a phone that alternates between files
nor two phones that push out each other's can have more than 20 prepared for each of them in a
minute.

`mobile-watch.test.ts` holds this section: the watch-then-snapshot order, coalescing, a device
revoked while a change is being authorized, runs outside the scope, a run-scoped device that
sees the same frames and lifecycle with and without a flood of runs it may not read, the close
codes, the buckets, and renewal with the key, without it and with a replayed nonce.

## Mobile attention alerts

Experimental, behind the `mobile-companion` flag (#475, protocol 2.123). An enrolled phone can be
told that something waits, with an alert that says how many things wait and nothing else. A
daemon sends alerts only once its config names a push provider (below); with none, phones can
register and nothing is sent.

**Registering.** `mobile.pushRegister { token, environment, topic }` stores the calling
device's push address, replacing any earlier one, and `mobile.pushUnregister {}` removes it.
Only a device credential holding `mobile.read` may call them, and only for its own enrollment:
no parameter names one. The caller is rechecked inside the address file's lock, so a revocation
that lands first refuses the call, and one that lands after deletes the address it wrote. The
methods write `auth/device-push.json` and nothing else, never the credential store or the
registry. A push token therefore never creates, restores or widens authority. Both are audited
as mutations; the audit target holds no token, and a refusal never repeats one.

An Android phone registers `{ provider: "fcm", token, topic }` instead (#1848): a Firebase Cloud
Messaging registration token (base64url and `:`, 100 to 1024 characters) and its application id,
with no `environment`. A register without `provider` is APNs, as before, and an address stored
before FCM reads as APNs. One enrollment holds one address of either kind; a rotated or
reinstalled app's new token replaces the old one under the same rules, so token rotation cannot
create or restore authority, and a token registered by two enrollments is two addresses, each
alerted only within its own enrollment's live authority.

**What is alerted.** The outbox reconciles after run changes and every five seconds. For each
enrollment that is live (not revoked or expired, its credential live and holding `mobile.read`)
and has an address, it reads what waits within that device's scope from the same projections
`mobile.attention` answers from, and alerts:

- a permission ask at once;
- a gate once it has been pending for sixty seconds;
- a failed root run once, if it failed after the address was registered and within a day.

Each alert is recorded under `(enrollmentId, requestId or runId, revision, tier)`, where the
revision is when the item opened. An item is alerted once per revision. An item answered,
moved out of scope, or whose device was revoked before its alert left is withdrawn and never
sent. An alert that cannot be sent within an hour expires.

**Rechecked at handoff.** Recording an alert as `sending`, and sending earlier devices' alerts
in the same pass, takes time. So right before the provider is called the outbox reads
everything again. The enrollment must still be live with exactly the same authority: the same
credential, principal, scope, policy revision and grants. The address must be exactly the one
planned, with the same token, environment, topic and registration time. Each item must still
be pending, visible to the device's current principal, due and not expired. Anything that fails
is withdrawn or expired and is never sent. The count and badge come from this fresh read, not
from the plan. If the sources cannot be read at that moment, nothing is sent and the alert waits
for the next pass. Reading the items awaits the projections and the run authorization, and the
device may be revoked, expire or get a new address meanwhile. So after those reads the
enrollment and the address are checked once more, synchronously, and nothing is awaited between
that check and the provider call.

**What an alert holds.** Only one of two fixed templates (`MobilePushPayloadSchema` in
`packages/protocol/src/mobile-push.ts`). When anything waits on an answer:

```json
{ "aps": { "alert": { "loc-key": "ATTENTION_WAITING", "loc-args": ["2"] }, "badge": 2,
  "thread-id": "attention", "category": "ORRERY_ATTENTION" }, "h": "<random hint id>" }
```

When the alert is only for a failed run and nothing waits on an answer, it carries no count,
so a failure never announces "0 waiting", and its badge of zero clears the app icon:

```json
{ "aps": { "alert": { "loc-key": "ATTENTION_FAILED" }, "badge": 0,
  "thread-id": "attention", "category": "ORRERY_ATTENTION" }, "h": "<random hint id>" }
```

An FCM message carries the same fields as a data-only message (no `notification` block),
flattened to strings (`MobilePushFcmDataSchema`): `locKey`, `count` (waiting only), `badge`,
`threadId`, `category` and `h`. The Android app renders the fixed text itself.

The number is the device's waiting count, the same one `mobile.attention` reports, and is
never zero. With nothing waiting and no failure to announce, no alert is sent. `h` is 128
random bits with no meaning outside the daemon. No run, workflow, host, question, option,
artifact or error text is ever in an alert. The payload is checked against the strict schema
before any provider sees it. The category has no actions, so nothing on a lock screen or a Watch
can act. Every alert uses one collapse key, so a newer alert replaces an older one on the phone.
One alert per device per pass covers everything that came due for it.

**Persist, then send.** The journal, `auth/mobile-outbox.json` (mode `0600`, replaced
atomically, written by the daemon alone), records an alert as `sending` before the provider is
called and records the answer after. A daemon that stops between the two sends that alert again
on restart, so delivery is at least once, and the collapse key makes the repeat replace the
first. The journal keeps an entry only while its item is still due. It tracks at most a hundred
due items per device, the longest due first (more still count in the alert's number), and two
thousand entries in all. A journal
that cannot be read is treated as empty: the worst outcome is a repeated alert.

**Provider answers.** A provider (`PushProvider` in `packages/daemon/src/push/`) answers
`accepted`, `retry`, `expired` or `unregistered`. `retry` (a 429, a 5xx or a network failure)
keeps the alert queued and holds that device back, from five seconds doubling to ten minutes,
never less than the provider's `Retry-After`. `expired` (the alert's expiry passed before the
provider could hand it to APNs or FCM, so nothing was sent) ends the entries whose expiry it
carried as expired, decides any later one again next pass, and touches neither the address nor
the backoff. `unregistered` ends the alert and deletes the address, but only if it is still
exactly the registration that was sent to: the same service, token, environment, topic and
registration generation. Every `mobile.pushRegister` writes a new generation, higher than any the
address file has held (the file keeps its high-water mark through removals), so a delayed
`unregistered` for an earlier registration never removes a newer one, even of the same token.

**Providers.** `mobile.push` in the config picks one when `orrery serve` starts (restart it
after a change). Secrets are named by file, never written in the config; a relative path is
resolved from the config file's directory, and the files belong outside the workspace.

```yaml
mobile:
  push:
    provider: relay            # or apns, or none (the default)
    url: https://<relay address>
    credentialFile: /etc/orrery/push-relay.token
```

- `relay` (the default path) posts to the push-only relay Worker
  ([`tools/deploy/push-relay`](../tools/deploy/push-relay/README.md)), which holds the APNs key
  and the FCM service account, and sends each address to its own service (#1848). An FCM
  address's request has `provider: "fcm"` in place of `environment`. A relay with no key for a
  service answers a typed `provider-not-configured`, which the outbox retries on its backoff and
  reports in health.
  The daemon holds only its relay credential, a bearer token; the Worker keeps only its SHA-256.
  The request names the fixed template and carries its numbers (`token`, `environment`,
  `template`, `count`, `badge`, `collapseKey`, `expiresAt`, `hint`) and never text, and the
  Worker refuses any other shape, so even a stolen relay credential cannot put words on a phone.
  The URL must be `https:`; redirects are refused. The credential file must hold one relay token
  and nothing else, so a config that points it at another file cannot send that file anywhere.
  The Worker reads at most 2048 body bytes as a stream, cancelling and answering 413 past that
  (with or without a `Content-Length`) before it parses, rate limits, signs or calls APNs, and
  limits each device token to twenty alerts a minute. The maintainers deploy it from a private
  infrastructure repository that vendors the exact `worker.js` from this one, like the update
  feed Worker, so account details and the relay's secrets stay out of this repository.
- `apns` (`keyFile`, `keyId`, `teamId`, `topic`) signs and calls APNs from the daemon, for a host
  that holds its own `.p8` key. The key is read once at start, never sent, and used only to sign
  an ES256 provider token, which is reused for fifty minutes and signed again at once if APNs
  refuses it. The alert goes to the sandbox or production host the device registered with, with
  `apns-push-type: alert`, the alert's expiry as `apns-expiration` and the one collapse key as
  `apns-collapse-id`. It never sends an FCM address to APNs: it answers
  `provider-not-configured`, since FCM goes only through the relay.

A provider that cannot be built (a missing file, a credential that is not a relay token, a key
that is not a P-256 key) is reported in the daemon's log at start and left out: nothing is sent.
Both map their upstream's answers the same way: accepted, `unregistered` for APNs 410 or 400
`BadDeviceToken` or `Unregistered` (and, through the relay, for FCM only a 404 `UNREGISTERED` or a
400 `INVALID_ARGUMENT` naming `message.token`), `rate-limited` for 429, `network` when the
upstream cannot be reached, and `server` for anything else (a 5xx, a refused provider token, a bad
topic), which is retried until the alert expires. Only `unregistered` deletes an address. A
refusal of the sender's own setup, never of the token (APNs `DeviceTokenNotForTopic`, which a
wrong configured topic gives for every device; FCM `SENDER_ID_MISMATCH`, `THIRD_PARTY_AUTH_ERROR`,
any other 401 or 403, or a 404 that is not `UNREGISTERED`, such as an unknown project), is
`server` with the reason `provider-rejected-config`: the address is kept and retried on the
backoff, so it works again as soon as the operator fixes the key or the project. The relay's
answer body is read as a stream of at most 1 KiB and cancelled past it.

**Health.** `devices.list` gives each device `push`: whether an address is registered, its
`provider` (`apns` or `fcm`) and, for APNs, its environment, `lastAcceptedAt` with `acceptedBy`
(the service that accepted an alert: "accepted by FCM" or "accepted by APNs", which is not
delivery to the phone, display, attention, a decision or execution), and `lastErrorClass`
(`rate-limited`, `server`, `network` or `unregistered`) with `lastErrorAt` and, when the relay
has no key for the device's service, `lastErrorReason: provider-not-configured`, or when the
service refused the relay's own project, credentials or topic, `provider-rejected-config`. No
token is listed.

`mobile-outbox.test.ts` holds the outbox: a restart at each boundary of a pass, duplicates,
saturation, expiry, retry, 429 and 5xx, unregistered, planted secrets that must not appear
in any payload, items resolved, hidden or expired between the durable enqueue and the provider
handoff (including during another device's send), authority and address changes at handoff
(including a revocation, expiry or new address while the projection read or run authorization
is in flight), and the two templates, and the same again through an FCM address (#1848).
`mobile-push.test.ts` holds the methods over a real daemon, for both kinds of address.
`push-adapters.test.ts` holds both providers, `apns` against a local HTTP/2 server with a
certificate made in the test and `relay` against a local relay, and the `mobile.push` config;
`tools/test/push-relay.test.js` holds the Worker: template refusal, auth, the body limit,
rate limit and the provider token's shape and signature, and for FCM a fake FCM and a fake
Google token endpoint that verifies the RS256 grant against a key made in the test.

## Mobile commands

Experimental, behind the `mobile-companion` flag (#476, protocol 2.124). A paired phone may cancel
runs and answer phone gates (protocol 2.172), and nothing else. Every other gate stays on the
desktop (below): the `answer` kind is served, and every unmarked gate refuses it. The
four methods are `mobile.catalog`, `mobile.commandPrepare`, `mobile.commandSubmit` and
`mobile.commandGet` (`packages/protocol/src/mobile.ts`; the daemon side is
`packages/daemon/src/mobile-commands.ts`). They are registered only when the read facade is,
and only on a daemon with the control model and #474's keyed operator command model. With the
flag off, or without those services, the methods do not exist.

**Enabling commands.** A device starts read-only. Only the owner, with `devices.manage`, sets
`devices.setPolicy { policy: { mode: "commands" } }` or `devices.setMode { mode: "commands" }`;
a device credential can never call either method, so a device can never upgrade itself. The policy is written to the enrollment, then the
device's own credential gains the `mobile.command` grant; `read-only` writes the policy and
then removes the grant. A command needs both, so a failure between the two writes refuses
commands until the owner sets the policy again. Each change makes a new `policyRevision`, so
presentations and cursors made before it stop matching. A daemon that does not serve commands
refuses the `commands` mode rather than store it. The mode is also refused for a device that
registered no confirmation key, and a pinned `launch` list is refused (`NOT_SUPPORTED`,
`reason: "launch-not-available"`) rather than stored.

`devices.setPolicy` replaces the whole policy: one that does not name `artifactBodies` withdraws
the artifact-body grant, as it always has. `devices.setMode { enrollmentId, mode }` (protocol
2.171) changes the mode alone: it keeps the grant the registry holds, read in the same
transaction that sets the mode, so a list gone stale in one client can neither restore a grant
the owner withdrew in another nor widen one. It takes nothing else, and every other check is
`setPolicy`'s: the same refusals, the same credential grant written after the policy, a new
`policyRevision`.

The owner switches a device in two places, both with `devices.setMode`. In the desktop app,
Settings › Devices shows each active phone's mode and whether it registered a confirmation key,
with **Allow commands** and **Make read-only**; **Allow commands** is disabled, with the reason,
for a phone that registered no key. From the command line,
`orrery devices policy <enrollmentId> commands|read-only` calls it on the running daemon, so the
daemon decides whether it serves commands. Both look for `devices.setMode` in `hello.methods`
first. A daemon from before 2.171 has `devices.setPolicy` only, and replacing the whole policy
would need the grant read first and written back, which a stale read could get wrong; so on such
a daemon both refuse, saying the daemon needs an update, and send nothing. With no daemon
answering, `orrery devices policy <id> read-only` sets the mode on the auth directory directly,
as `orrery devices revoke` does, in one transaction under the registry's lock that keeps the
stored grant; `commands` is refused. That fallback is only for the default local daemon: a
daemon named with `--host`, `--port` or `ORRERY_DAEMON_URL` that does not answer is refused for
both modes and the local auth directory is left alone, since it need not be that daemon's. Both
are behind the `mobile-companion` flag.

**The confirmation key.** At pairing the phone may register a second P-256 key, `confirmKey`,
made with user-presence access control, in `devices.pairClaim`. The claim's proof then covers
it (a fifth line of `pairingProofMessage`), so the device key vouches for it and nobody can
add, drop or swap it in transit; the owner's code comparison still binds the claim to the
phone. It must differ from the device key. A device paired without one pairs again to enable
commands. This is the simplest path that needs no second enrollment protocol: there is no
method that adds or replaces a confirmation key later. `devices.list` shows its fingerprint.

**Default catalog policy** (design input 9). `answer` covers phone gates only (below): every
other gate stays on the desktop, as do a live ask, free text, a gate whose answer would compose a
protected Request revision, and anything whose evidence is truncated.
`cancel` covers runs in the device's scope. `launch` is not served: the catalog never lists it, and a preparation or
submission of it is refused `not-available`. A run executes under a credential that holds launch
authority for as long as it runs; a device credential holds none, and a phone must not borrow its
person's. Recording that a run came from a phone is attribution, not a grant. Launch stays
unavailable until there is an explicit least-privilege runtime authority bound to the enrollment
and the workflow. `coordinator.ask` is reserved and refused (`kind-reserved`); any other kind
is `kind-unknown`.

**Gate answers stay on the desktop, except phone gates.** A phone may answer a gate only if the
person sees the same decision on the phone that they would see on the desktop. Everything that
gives a gate's options their meaning is its workflow author's text: the question, each option's
label and each option's id. An id is a wire key, not a promise about what the option does: a gate
can use the ids `yes` and `no` with the labels "Keep the current release" and "Roll back". A phone
that showed its own generic words for an id would still submit a valid command for a decision the
person did not see. So no gate is phone-safe by its words.

A **phone gate** (protocol 2.172) is phone-safe by its graph. The workflow marks the gate
`phone: continue-or-stop` ([WORKFLOWS.md](WORKFLOWS.md#phone-gates-phone-continue-or-stop)), and
loading it proves, from the edges, that one of its exactly two options routes past the gate and
the other to an `end` with outcome `cancelled` or `failure` (`phoneGateOf` in `@orrery/core`).
Nothing is inferred from ids or labels. The phone shows only Orrery's words: "Let `<workflow>`
continue past `<step>`?", built from the root workflow id and the gate's node id (at most 80
characters, as its author wrote it), with **Continue** and **Stop the run**, and the consequence
`ANSWER_CONTINUE` or `ANSWER_STOP`. No question, label, consequence clause or prompt is sent.

- **Where it is read.** The read model reads the marker from the definition the run pinned (the
  stored snapshot, with the run's provenance revision checked), never from the file on disk, and
  only for a durable gate whose offered options are exactly the two the definition declares
  (`ReadModel.inputPhoneGate`). A run that pinned no definition has no phone gate. Any doubt is
  no marker.
- **Who gets it.** The attention item carries `phoneGate` only for a device that could answer it
  now: the daemon serves commands, the policy is `commands`, the device registered a confirmation
  key and its credential holds the command grant, and the run is in the scope it acts in (the
  same check `mobile.commandPrepare` makes first). A read-only, ungranted, keyless or out-of-scope
  device never gets it. A presentation carries it only when actionable.
- **Rechecked at answer time.** `mobile.commandPrepare` and `mobile.commandSubmit` both read the
  gate again (`phoneSafeGate` in `mobile-commands.ts`). The marker's shape, workflow id, step name
  and two option ids are part of the presentation revision, so a gate whose marker, options or
  effects changed after the phone read it is refused `stale`, and a gate no longer marked is
  `not-available` with no nonce. The policy revision and the confirmation key are checked as for
  every command.
- **One effect.** The answer goes through #474's keyed answer with `resume: false`, as a desktop
  operator's durable answer does: exactly one `human.answered`, nothing cancelled. The run takes
  the chosen edge when it is resumed on the desktop; a device holds no authority to run work.

Every other gate is refused: a preparation of an `answer`, whatever option it names (an id the gate
declares, one it does not, or the probe id earlier phone builds sent to learn a gate's options), is
a presentation that is never actionable: `blocked: "not-available"`, no option ids, no labels, no
question, no nonce or expiry. Nothing is kept or recorded for a refused preparation, so it cannot
be submitted (a submission of its revision is refused `nonce`). The phone says "Answer this one in
Orrery on your desktop." Cancel is unaffected. Earlier builds of this experimental surface offered
a gate with declared options and sent their ids. An answer one of those builds recorded is never
submitted again, on a phone gate or not: a retry under its id only reads its receipt from the
retry journal (as `mobile.commandGet` does), so a settled answer still reads as it did and one that
never settled is refused `not-available` with no effect, its record kept for `mobile.commandGet`.
A phone gate answer is recorded with a basis that says so; only such a record is ever retried
through the keyed answer, after the gate is verified again.

**A submission, in order.**

1. The device is who it says and within its allowance (the read facade's gate), its policy is
   `commands`, and it enrolled a confirmation key. A read-only enrollment is `AUTH_FORBIDDEN`.
2. The kind is served, and the target and payload are exactly that kind's.
3. The nonce from a live `mobile.commandPrepare` of the same `presentationRevision` is taken,
   and spent whatever follows. It lives two minutes, in memory, so a restart prepares again.
4. The confirmation key's ECDSA P-256 SHA-256 signature must verify over
   `mobileCommandSigningMessage`: a fixed first line, the workspace, the enrollment, the
   `commandId`, the kind, the presentation revision, the nonce, and one line per target and
   payload member. No pairing or renewal signature is ever a command's.
5. The presentation is made again and must have the same revision: a gate asked again, a run
   that ended, a policy change or new evidence refuses it as `stale`.
6. The `commandId` is recorded with the enrollment (`devices.json`, last 200), with a digest of
   what was signed and the nonce. Then the shared service runs with the retry key
   `mobile:<enrollmentId>:<commandId>`. An answer passes its #474 presentation revision, so the
   writer fence checks it again under the run's lease.

**Retries.** A resubmission of the same `commandId` must carry the same command and a valid
signature over the nonce the first submission spent; it gets the original receipt from the
retry journal, which recovers an interrupted command exactly as #474 describes and never
applies it twice. A different command under the same id is `conflict`. A submission refused
before any effect lets its id go, and a new confirmation is needed. `mobile.commandGet` reads a
receipt by id for this enrollment only, and never claims, applies or recovers anything.
`in-progress` means the outcome is unknown: the phone asks again and never resends the intent
under a new id. A retried cancel whose interrupted attempt left the run ended without that
command's own `run.cancelled` marker resolves `unknown` (#474), and nothing is cancelled again.

**As whom.** The command is authorized by the device's own credential and no other. Its
permission and its resource scope come from that one live credential together
(`deviceCommandPrincipal` in `mobile-commands.ts`): while the enrollment's policy is `commands`
and the credential holds `mobile.command`, it acts with exactly the permission its kind needs
(`inputs.answer` for `answer`, `runs.control` for `cancel`) within the scope the device was
paired with. No other credential of the person is consulted, so a permission held on one
credential and a scope held on another never combine. The check runs after each await and again
at the effect boundary: under the run's lease immediately before `human.answered` or
`run.cancelled` is appended (or before a live run's abort), through #474's guard. Revoking the
device, setting it `read-only` or removing its grant ends it there. The confirmation key's
signature and the person's confirmation are a separate condition: they never widen the server's
grant. The run's log records the human principal and the device's credential, as any verified
actor. Every receipt and every
`mobile.commandSubmit` audit entry records `{ principalId, enrollmentId, via: "mobile" }`, the
`commandId`, the kind and the outcome or the refusal reason.

**Errors.** A refusal is `MOBILE_COMMAND_REFUSED` with `{ retryable: false, reason }`, one of
`MOBILE_COMMAND_REFUSALS`, and one fixed message. A shared service's own refusal is mapped
(`INPUT_STALE` to `stale`, `RETRY_CONFLICT` to `conflict`, an answered gate or an ended run to
`not-available`); anything else is `MOBILE_UNAVAILABLE`. No text a run or a service wrote leaves.

**Rate limits.** Beside the read buckets: thirty preparations and ten submissions a minute per
enrollment. `mobile.catalog` and `mobile.commandGet` are reads.

`mobile-commands.test.ts` holds this section.

## Permission matrix

This table is `OPERATIONS` in `auth/operations.ts`, and `auth-operations.test.ts` checks
that the two match. A method that is missing from the table is refused with
`AUTH_FORBIDDEN`, even if a method table answers it.

| Method | Permission | Resource check | Audited |
| --- | --- | --- | --- |
| `operator.discover` | any authenticated principal | Credential-only safe target and implemented operation discovery. | — |
| `operator.page` | any authenticated principal | Closed collection selects its grant in OperatorReadModel before validation; resource filtering precedes pagination. | — |
| `operator.config` | `config.read` | Allowlisted generation status only. | — |
| `operator.preflight` | `runs.start` | Authorized workflow and captured generation; no side effects. | — |
| `operator.hostResources` | `host.telemetry.read` | Mounted by `orrery serve` on token daemons; separate caller-visible runs.read checks; policy in host-resource-access-policy.md. | — |
| `operator.artifact` | `artifacts.read` | Exact run/artifact relation, plus runs.read; bounded sensitive-content projection. | — |
| `dashboard.session` | any authenticated principal | Only with the `daemon-dashboard` flag on, token daemons. The caller's own principal, scope and credential expiry, and how each part of the overview stands for it (`ok`, `forbidden`, `unavailable`); read-only (#2004). | — |
| `dashboard.overview` | any authenticated principal | Only with the `daemon-dashboard` flag on, token daemons. Each part checks its own grant in the facade and answers `forbidden` without it: run counts and the waiting count need `runs.read`, agent health `agents.read`, host resources `host.telemetry.read`; session slots are what `hello` tells every caller. Every part is the caller's own guarded read (`runs.list` totals, `inputs.list` `waiting`, `agents.list`, `operator.hostResources`), so the scope filter and recount are the guard's; counts and states only, never a row, a variable, output or error text (#2004). | — |
| `dashboard.runs` | any authenticated principal | Only with the `daemon-dashboard` flag on, token daemons. Needs `runs.read` in the facade, else the part answers `forbidden`. A page of the caller's own guarded `runs.list` (its scope filter, order and cursor), as allowlisted rows: workflow, status, public title, times, agent, parent or delegating daemon. An agent's host is added only for a caller whose own `agents.list` names it. The cursor is sealed per boot and bound to the caller's authority and the status filter (#2005). | — |
| `dashboard.run` | any authenticated principal | As `dashboard.runs`, for one run: the caller's own guarded `runs.get` and `inputs.list`, so the run check is the guard's. A run outside the caller's scope, a run that does not exist and a dry run answer the same `RUN_NOT_FOUND`. Steps are status and structure only (#2005). | — |
| `dashboard.attention` | any authenticated principal | As `dashboard.runs`: the caller's own guarded `inputs.list` (and its `waiting` count) and `runs.list` of failed runs. An item says where something waits; never the question, an option, a tool call or an artifact (#2005). | — |
| `dashboard.agents` | any authenticated principal | Only with the `daemon-dashboard` flag on, token daemons. Configured agents need `agents.read` (the caller's own guarded `agents.list`: kind, host, roles, health, session use; never a command, an environment or error text); steps in progress on an agent need `runs.read` (the caller's own `runs.list` and `runs.get`); session slots are what `hello` tells every caller (#2005). | — |
| `dashboard.watch` | any authenticated principal | Only with the `daemon-dashboard` flag on, token daemons, and only on `/socket` (`/rpc` answers `NOT_SUPPORTED`). Starts the connection's one stream of `dashboard.invalidated` notifications, each derived from a run, step, ask or agent notification that passed the notification check below for this caller at that moment. At most 16 watches a credential and 128 a daemon; past either the answer is the retryable `WATCH_LIMITED` refusal (#2007). | — |
| `dashboard.fleet` | any authenticated principal | Only with the `daemon-dashboard` flag on, token daemons, and only on a hub (`dashboard.members` configured). Answered from what the hub holds in memory; no member is reached by the call. A caller whose scope on the hub is not unrestricted gets `forbidden` for every member; an unrestricted caller gets each part of a member's overview only under the grant that part needs on the hub. A member's `context`, the error behind its state, host names, addresses and credential ids are never in the answer. In the browser session's method list, under the same rules (#2012, opened to a browser for the Fleet screen of #2013). | — |
| `dashboard.files` | any authenticated principal | Only with the `daemon-dashboard` and `remote-files` flags both on, token daemons. The files of one run: its deliverables and the pictures and audio an agent returned, never a workspace file. Needs `artifacts.read` in the facade, else the part answers `forbidden`; the run is found by the caller's own guarded `runs.get` (a run outside the scope, one that does not exist and a dry run answer the same `RUN_NOT_FOUND`), the deliverables by its own guarded `artifacts.list`, and each file described by its own guarded `files.stat`. A file that is not sent says why in one fixed sentence and has no address. In the browser session's method list, under the same rules; the bytes are at [the address of a file](#the-address-of-a-file-2547) (2.197, #2547). | — |
| `dashboard.status` | `config.read` | Only with the `daemon-dashboard` flag on, token daemons. Whether the dashboard is served, each listener that carries it with its URL (and the local network listener's certificate fingerprint, when there is one), the role, how many browser sessions are open against the limit, and on a hub each member's state and fixed reason. No credential, cookie or address of a client. Not in the browser session's method list (2.98, #2017). | — |
| `dashboard.sessions.list` | `config.read` | Only with the `daemon-dashboard` flag on, token daemons. The open browser sessions: a public id drawn apart from the cookie, the credential id and principal, the listener, the client address it signed in from, created, last seen, idle end, end, and open event streams. Never a cookie, a token or a hash of either. Each session's credential is read again first, and one that lapsed ends then (`session.closed`). Not in the browser session's method list (2.98, #2017). | — |
| `dashboard.sessions.revoke` | `config.write` | Only with the `daemon-dashboard` flag on, token daemons; absent on `--read-only`. Ends one browser session by its public id (`revoked: false` when none is open with it): its next request is refused, a read it has in flight is withheld, and its event streams end at once. The credential is untouched and still signs in. The audit target is the public `id` only, and a `session.closed` record with `reason: "revoked"` follows. Not in the browser session's method list (2.98, #2017). | mutation |
| `dashboard.signin.pending` | `config.read` | Only with the `daemon-dashboard` flag on, token daemons, and a daemon that writes (absent on `--read-only`). The browsers waiting for approve-in-app sign-in: each request's code, the listener it arrived on, the client address the listener saw, when it was made and when it ends. At most 5. Never a cookie or a token. Not in the browser session's method list (2.99, #2018). A change to the list is pushed as `dashboard.signin.changed` (2.106) to subscribers holding the same grant, with no code in it (see Notifications). | — |
| `dashboard.signin.approve` | `permissions.grant` | additionally `config.write`. On the same terms. An approval transfers authority, so it is not an ordinary configuration write: the approver needs `permissions.grant` (which only the owner preset holds), an unrestricted scope, and every grant of the preset it issues, read from its credential as the file holds it now, before the code is compared and again inside the transaction that mints the credential, under the credentials file's lock after the file is reloaded and before anything is written (so an approver revoked, narrowed or shortened while the issue waited for the lock is judged as it is then). Refused at either point (`AUTH_FORBIDDEN`, or `AUTH_INVALID` for a credential revoked or expired meanwhile), nothing is issued, no wrong answer is counted and the request keeps waiting. The issued credential ends no later than the approver's own, as read in that same transaction. Approves the waiting request a code names, compared in constant time with every waiting code: issues a fresh credential from a read-only preset (`dashboard`, or `viewer`) for a principal that names the browser, ending in 7 days unless `expiresAt` (at most 30) says otherwise, and binds it to that request. Its token is discarded as it is issued; only the browser holding the request's pre-session cookie claims a session from it. A code that matches no waiting request answers `approved: false` and counts a wrong answer against every waiting request; the third voids one. The audit target is the issued `credentialId` only, never the code. Not in the browser session's method list (2.99, #2018). | mutation |
| `dashboard.signin.deny` | `config.write` | On the same terms. Ends the waiting request a code names (`denied: false` when none, which counts as a wrong answer too). Its browser's next wait is refused. A denial issues and transfers nothing, so `config.write` is enough. No target in the audit record. Not in the browser session's method list (2.99, #2018). | mutation |
| `dashboard.runs` / `run` / `attention` / `agents` / `files` with `daemon` | any authenticated principal | Only on a hub, from a bearer caller on `/rpc` or `/socket` or a browser session through `POST /dashboard/api/rpc` (#2013); `daemon` on a standalone daemon or naming a member the hub does not read is `NOT_SUPPORTED`. The hub makes that one read of that member by its fixed name over the enrolled link (the same proof and authority checks as its polls), with only the params it parsed. A caller whose scope on the hub is restricted gets every part `forbidden` for any id, and nothing is asked of a member. Otherwise each part only under its grant on the hub, a run's or live session's host only with `agents.read` there, the hub's context, a revision over what this caller sees, and cursors re-sealed to this caller, member and filter. A member's failure is a fixed word. At most 4 relayed reads at once (2.97, #2012). A member's files (`files`, 2.197, #2547) are listed without an address: the bytes are never relayed. | — |
| `operator.submitRequest` | `runs.start` | Also requires `plan.write` before validation; current target, workspace Request admission and authorized workflow. | mutation |
| `operator.admitRun` | `runs.start` | Current target, authorized workflow and linked Request/work-item grants. | mutation |
| `operator.admission` | `runs.start` | Current target and own operation in this workspace; original grants/resources, including `plan.write` for Request receipts. | — |
| `operator.reconcileAdmission` | `runs.start` | Same receipt authority; attachment separately requires current execution authority. | mutation |
| `operator.cancel` | `runs.control` | Current target, then existing guarded `runs.cancel` checks the exact run. | mutation |
| `operator.answer` | `inputs.answer` | Current target, then existing guarded `inputs.answer` checks the exact durable or live decision. | decision |
| `operator.commandStatus` | `runs.read` | Current target and own keyed answer or cancel in this workspace; the command's own grant (`inputs.answer` or `runs.control`) and run access. Never claims, repairs or applies. | — |
| `operator.continueRun` | `runs.control` | Current target, sealed run and issued boundary; an included decision also requires `inputs.answer`. | mutation |
| `operator.continuation` | `runs.read` | Current target and the sealed receipt's run; locator IDs grant no authority. | — |
| `operator.reconcileContinuation` | `runs.control` | Current target, original principal and run; original decision also needs `inputs.answer`, with separate execution-authority checks. | mutation |
| `operator.revise` | `inputs.answer` | Also requires `runs.control` before validation; current target, exact durable run/input and declared destination. | decision |
| `operator.liveSession` | `runs.read` | Only with the `coordinator` flag on; absent on `--read-only`. Current target, then the existing guarded `runs.liveSession` checks the exact run; `absent` (why no session, what does work instead) is read only after it allowed the run (2.86, #1887). | — |
| `operator.controlSession` | `runs.control` | Also requires `runs.read` before validation; only with the `coordinator` flag on; absent on `--read-only`. Current target, then the guarded `runs.liveSession` and `runs.controlSession` check the exact run. A message (`steer`), `model`, `effort` or `stop-task` only: `permission-mode` and the MCP kinds are refused by the schema. The run log's `agent.session.controlled` names the caller as actor and the `route` (`operator`, or `coordinator` for the coordinator's gateway), never the text (2.86, #1887). | mutation |
| `hello` | any authenticated principal | `methods` and `capabilities` are filtered to what the principal may use; `storeDir` needs `config.read` | — |
| `runs.list` | `runs.read` | filtered to visible runs; `total` and paging recomputed | — |
| `runs.get` | `runs.read` | the run | — |
| `runs.events` | `runs.read` | the run | — |
| `runs.recovery` | `runs.read` | the run; read-only, a run started by another principal is shown as not theirs to recover; without `artifacts.read` no artifact is read or named | — |
| `runs.dryRunReport` | `runs.read` | the run; read-only; refused for a run that is not a dry run (#183) | — |
| `search` | `runs.read` | a run-restricted caller must name one run, which is authorized before the scan (no `runId` is `AUTH_FORBIDDEN`), and a named run it cannot see answers empty; artifact hits and artifact events need `artifacts.read` | — |
| `inputs.revise` | `inputs.answer` | also requires `runs.control`; exact durable run, input and declared destination | decision |
| `inputs.replaceRevision` | `inputs.answer` | also requires `runs.control`; exact undelivered destination/attempt and CAS | mutation |
| `inputs.revisionPending` | `runs.read` | exact run; protected payload also requires `inputs.answer` and `runs.control` | — |
| `inputs.list` | `runs.read` | filtered to visible runs; `waiting` recomputed | — |
| `claims.list` | `runs.read` | filtered to claims held by visible runs | — |
| `artifacts.list` | `artifacts.read` | filtered to visible runs; `total` recomputed | — |
| `artifacts.get` | `artifacts.read` | the artifact's run | — |
| `files.stat` | `artifacts.read` | only with the incubating `remote-files` flag on; the run of the record the ref names, for an artifact as `artifacts.get`; what the file would be sent as, or why it is not (#2534). A ref to a file in a run's workspace needs `runs.read` and `files.read` instead, and that run (#2539) | workspace refs: one record for each caller and address, file and version, and every refusal |
| `files.read` | `artifacts.read` | as `files.stat`, a workspace ref included, on every piece; at most 1 MiB of exactly the version named by its hash, else `FILE_CHANGED` (#2534) | as `files.stat` |
| `files.list` | `artifacts.read` | only with the incubating `remote-files` flag on; the run. Names, sizes and times, never contents. Files in the run's workspace are listed for a caller who also holds what a workspace ref needs, and are otherwise left out with `withheld` (#2544) | one record a minute for each caller and address, and run, without the names |
| `workflows.list` | `workflows.read` | filtered to the workflow scope | — |
| `workflows.get` | `workflows.read` | the workflow (by root id) | — |
| `workflows.validateInputs` | `runs.start` | the selected workflow, before any schema or input diagnostic (reserved for #330) | — |
| `requests.submit` | `plan.write` | plus `runs.start`; workspace Request admission | mutation |
| `requests.reconcile` | `plan.write` | plus `runs.start`; own admission in this workspace | mutation |
| `requests.admission` | `plan.write` | plus `runs.start`; own admission in this workspace | — |
| `requests.admissions` | `plan.write` | plus `runs.start`; own admissions in this workspace | — |
| `runs.start` | `runs.start` | the workflow; the new run is attributed to the caller | mutation |
| `runs.admit` | `runs.start` | the workflow and authorized associations; prompt durable receipt | mutation |
| `admissions.find` | `runs.start` | own direct admission by idempotency key; never claims the key | — |
| `admissions.fence` | `runs.start` | the workflow; claims an unused key so no later admission under it admits a run | mutation |
| `admissions.get` | `runs.start` | own operation, original grants and resources; Request also needs `plan.write` | — |
| `admissions.reconcile` | `runs.start` | own operation, original grants/resources; attachment requires current execution authority | mutation |
| `runs.resume` | `runs.control` | the run | mutation |
| `runs.continue` | `runs.control` | exact sealed run and issued boundary; an included decision also requires `inputs.answer` | mutation |
| `continuations.get` | `runs.read` | the sealed receipt's run; a locator or CAS token is not authority | — |
| `continuations.reconcile` | `runs.control` | original principal and run; original decision also requires `inputs.answer`, execution authority is rechecked separately | mutation |
| `runs.cancel` | `runs.control` | the run | mutation |
| `runs.reviewEffect` | `runs.control` | the run; one review of an uncertain step attempt | mutation |
| `runs.restoreFiles` | `runs.control` | the run; one restore of an uncertain step attempt's files, at most once | mutation |
| `runs.liveSession` | `runs.read` | the run; a running step's live agent session and its diagnostics (#1144, #1181) | — |
| `runs.controlSession` | `runs.control` | the run; one live control of a running step's agent session (#1144, #1181) | mutation |
| `runs.recover` | `runs.start` | the source run, plus its workflow and authorized associations as `runs.admit`; only the principal that started it; prompt durable receipt | mutation |
| `inputs.answer` | `inputs.answer` | the exact open gate and its run; `always` also needs `permissions.grant` | decision |
| `claims.release` | `claims.release` | the claim's owning run | mutation |
| `templates.get` | `config.read` | workspace-wide authorized source catalog | — |
| `templates.history` | `config.read` | acknowledged local revision digests and activation IDs; no historical source | — |
| `templates.validate` | `config.read` | canonical candidate catalog; no writes | — |
| `templates.preview` | `config.read` | explicit fixture bodies only; no agents or secret resolution | — |
| `templates.create` | `config.write` | additionally config.read; derive a new template's source only, refused when the id or a file at its path exists or no `templates` pattern covers it (#1379) | — |
| `templates.variant` | `config.write` | additionally config.read; derive source only | — |
| `templates.save` | `config.write` | additionally config.read; one reviewed source under config lock | mutation |
| `templates.publish` | `config.write` | additionally config.read; guarded catalog and generation Apply | mutation |
| `templates.delete` | `config.write` | additionally config.read; removes one reviewed template file inside the configuration directory, refused while any step or template uses it, and never rewrites a reference (#1378) | mutation |
| `templates.rename` | `config.write` | additionally config.read; rewrites one reviewed template's id and every use of it (workflow steps, partial includes in templates and workflow text) inside the configuration directory under the review token, refused while a configured source cannot be checked or a use cannot be rewritten exactly; activates one generation and restores every file on refusal (#1606) | mutation |
| `workflowDrafts.get` | `config.read` | the caller's draft, or another principal's read-only; published layout | — |
| `workflowDrafts.listNew` | `config.read` | where a new workflow's file would go, and every never-published draft's id, name, path and owner (#1373) | — |
| `workflowDrafts.create` | `config.write` | additionally config.read; a draft of a workflow that does not exist yet, in `.drafts/new/` under the configuration directory, refused when the id is registered, drafted or a file is at the target; publish creates the file exclusively and never overwrites (#1373); a starter (#1377) also brings prompt templates, each written the same way and never over a template already in the workspace; `from.kind: "run"` (#2446) also needs runs.read on that run, rechecked just before the draft is written, answers `RUN_NOT_FOUND` for a hidden one, and copies only the graph a one-off run recorded | mutation |
| `workflowDrafts.open` | `config.write` | additionally config.read; creates the caller's draft file beside the workflow, never the workflow | mutation |
| `workflowDrafts.apply` | `config.write` | additionally config.read; owner-only, revision-checked semantic edits to the draft's YAML and layout | mutation |
| `workflowDrafts.undo` | `config.write` | additionally config.read; owner-only, revision-checked | mutation |
| `workflowDrafts.redo` | `config.write` | additionally config.read; owner-only, revision-checked | mutation |
| `workflowDrafts.review` | `config.write` | additionally config.read; owner-only; the exact bytes publish would write; no writes | — |
| `workflowDrafts.publish` | `config.write` | additionally config.read; owner-only, reviewed bytes under the config lock, base re-checked, generation Apply, file restored on refusal | mutation |
| `workflowDrafts.discard` | `config.write` | additionally config.read; owner-only, revision-checked; deletes the draft file only | mutation |
| `workflowDrafts.deleteWorkflow` | `config.write` | additionally config.read; removes one reviewed workflow file and its layout inside the configuration directory, refused while a setting or step refers to it, a reference cannot be checked, or a draft of it exists; never rewrites a reference (#1378) | mutation |
| `workflowDrafts.renameWorkflow` | `config.write` | additionally config.read; rewrites one reviewed workflow's id and every reference to it (program settings, other workflows' steps) inside the configuration directory under the review token, refused while a reference cannot be checked or a draft of it exists; restores every file on refusal (#1378) | mutation |
| `workflowDrafts.dryRun` | `config.write` | additionally config.read and runs.start; the workflow (`workflowId`), checked as a launch of it, and the caller's current authority and workflow scope rechecked immediately before the simulation is created; owner-only, revision-checked, refused while validation finds an error; the root is owned by the caller, durably, before anything drives it, as `runs.start`; simulates the draft with fixtures (no agent, workspace, secret, Request, work item or plugin node) and leaves a dry-run tree; writes no workflow file (#183) | mutation |
| `config.get` | `config.read` | workspace-wide | — |
| `config.set` | `config.write` | additionally config.read; workspace-wide unredacted Save/validation receipt | mutation |
| `permissions.saveJudgedRule` | `permissions.grant` | additionally config.write and config.read (its answer, duplicate included, says whether an equal rule is on file, its place and its end); workspace-wide; appends one plain-language rule to the sidecar under its lock, all three rechecked before the write | mutation |
| `config.apply` | `config.write` | workspace-wide | mutation |
| `plans.list` | `plan.read` | filtered to the plan scope | — |
| `plan.get` | `plan.read` | the plan (`planId`, id or key) in the plan scope; run ids outside the run scope withheld | — |
| `items.list` | `plan.read` | the plan (`planId`, id or key) in the plan scope; run ids outside the run scope withheld | — |
| `schedule.get` | `plan.read` | the plan (`planId`, id or key) in the plan scope; run ids outside the run scope withheld | — |
| `schedule.explain` | `plan.read` | the plan (`planId`, id or key) in the plan scope; run ids outside the run scope withheld | — |
| `dependencies.list` | `plan.read` | the plan (`planId`, id or key) in the plan scope; run ids outside the run scope withheld | — |
| `risks.list` | `plan.read` | the plan (`planId`, id or key) in the plan scope; run ids outside the run scope withheld | — |
| `decisions.list` | `plan.read` | the plan (`planId`, id or key) in the plan scope; run ids outside the run scope withheld | — |
| `journal.list` | `plan.read` | the plan (`planId`, id or key) in the plan scope; run ids outside the run scope withheld | — |
| `dependencies.waive` | `plan.write` | the plan (`planId`, id or key) in the plan scope | decision |
| `decisions.decide` | `plan.write` | the plan (`planId`, id or key) in the plan scope | decision |
| `decisions.reopen` | `plan.write` | the plan (`planId`, id or key) in the plan scope | decision |
| `risks.update` | `plan.write` | the plan (`planId`, id or key) in the plan scope | decision |
| `agents.list` | `agents.read` | workspace-wide; with the `tailnet-hosts` flag on and only for a caller that also holds `config.read` (rechecked against its current credential), also each remote pool's member ids and names, whether each is draining, the session cap learned from it and the slots held on each remote (`pools`, `sessionSlots.inUse.remotes`, #1237), never a destination or credential; without `config.read` the result has neither field | — |
| `agents.ping` | `agents.ping` | workspace-wide | mutation |
| `agents.detect` | `agents.read` | workspace-wide; takes preset ids or configured agent ids only (an unknown id is refused before any file is looked at), resolves and stats the command the daemon already knows, reads at most an 8-byte header, runs nothing and returns no path (#1370) | — |
| `secrets.list` | `secrets.read` | workspace-wide; filtered to the caller's grant | — |
| `secrets.check` | `secrets.read` | workspace-wide; filtered to the caller's grant | — |
| `judge.status` | `config.read` | workspace-wide; the caller's own grants; never a key or value | — |
| `remotes.list` | `config.read` | workspace-wide; the active configuration's delegation remotes with their pinned fingerprints and enrollment record (credential id only, never a token) (#1206); with the `daemon-dashboard` flag on, each row also carries `purposes`: the enrollment state of every purpose but delegation (2.95, #2011), again a credential id and its expiry and never a token | — |
| `remotes.binding` | `config.read` | workspace-wide; one remote as it resolves now and an opaque hash over its entry, credential file, credential id, enrollment record and pins (never a token); `remotes.enroll` with it as `expect` refuses a remote that changed since, before contacting it (#1229) | — |
| `remotes.tailnetBinding` | `config.read` | as `remotes.binding`, plus the tailnet node ID and name a remote is bound to (2.21, `tailnet-hosts` flag only); the only read a bound remote is reviewed through: `remotes.binding`, and `remotes.enroll` without `expect`, refuse one (reason `tailnet-bound`) (#1229) | — |
| `remotes.enroll` | `config.write` | additionally config.read; workspace-wide; absent on `--read-only`; refused unless the daemon still holds a first-run workspace's writer fence; pins the host keys the caller gave and saves (pasted) or has the remote issue the credential under the enrollment lock, as `orrery remote enroll` (#1206); with `expect`, refused before anything is contacted, saved or issued unless the remote still has that binding (#1229); with `purpose` (2.95, #2011) it enrolls for that purpose instead of delegation: `dashboard` needs the `daemon-dashboard` flag, takes no pasted credential, and has the remote issue a read-only, expiring one into that purpose's own files; the audit target is the remote `id` only, whatever the purpose | mutation |
| `memory.list` | `memory.read` | workspace-wide; only with the `project-memory` flag on; shared entries and the caller's own person's, decided from the exact credential (memory-people.ts); another person's entries are never listed (#1397) | — |
| `memory.get` | `memory.read` | as `memory.list`; another person's entry answers not found (#1397) | — |
| `memory.history` | `memory.read` | as `memory.get`: the moves of exactly the entries it answers for, from the journal, with who made each and any reason given (redacted when it was written); a consolidation's other entries and its key are left out (#1407) | — |
| `memory.add` | `memory.write` | flag on; absent on `--read-only`; the daemon owner's entry is active with trust `stated`, anyone else's is a shared proposal; the place is named by kind and filled in from the workspace identity and its configured `memory.repo`; redacted with the configured secrets; the audit target names no text (#1397) | mutation |
| `memory.supersede` | `memory.write` | flag on; absent on `--read-only`; the daemon owner only, over an entry they may change; the audit target is the replaced entry `id` (#1397) | mutation |
| `memory.pin` | `memory.write` | flag on; absent on `--read-only`; the daemon owner only; the reason is redacted like text; the audit target is the entry `id` (#1397) | mutation |
| `memory.unpin` | `memory.write` | as `memory.pin` (#1397) | mutation |
| `memory.forget` | `memory.write` | flag on; absent on `--read-only`; the daemon owner only; a tombstone then a purge of the entry's text, idempotent; answers where copies may remain; the audit target is the entry `id` (#1397) | mutation |
| `memory.digest` | `memory.read` | as `memory.list`; what the admission policy made active in a period and the proposals waiting, of shared entries and the caller's person's own only (#1403); for a person, the notes the promotion policy suggests they pin (#1404) | — |
| `memory.accept` | `memory.write` | flag on; absent on `--read-only`; the daemon owner only, over a proposal that is theirs or shared; active with trust `confirmed`, the person recorded, replacing the note it names; optional wording redacted with the configured secrets; the audit target is the entry `id` (#1403) | mutation |
| `memory.reject` | `memory.write` | as `memory.accept`, over a proposal; forgotten and purged as `memory.forget` (#1403) | mutation |
| `memory.undo` | `memory.write` | flag on; absent on `--read-only`; the daemon owner only, over their own note the admission policy made active and nobody has changed since; forgotten and purged as `memory.forget` (#1403) | mutation |
| `memory.declinePin` | `memory.write` | flag on; absent on `--read-only`; the daemon owner only, over an active unpinned note that is theirs or shared; kept beside the journal with the read counters, so no entry changes; the policy neither suggests nor pins the note again until later work confirms it (#1404) | mutation |
| `usage.summary` | `runs.read` | only with the incubating `usage-ledger` flag on; sums of the visible runs only, and the ids of the agents that ran in them; no prompt, output or credential (#345) | — |
| `devices.pairBegin` | `devices.manage` | workspace-wide; only with the `mobile-companion` flag on, on a token daemon; at most five pairings open at once; issues a pairing credential that expires within ten minutes; the device will act as the caller's principal; the audit target names no token (#472) | mutation |
| `devices.pairConfirm` | `devices.manage` | flag on; only the principal that began the pairing; the code must be the one derived from the key that claimed; three wrong codes void the pairing; the audit target is the `pairingId` (#472) | decision |
| `devices.list` | `devices.manage` | flag on; every enrollment and every pairing in progress, a device key as its fingerprint only, never a token (#472); each device's push health, never its push token (#475) | — |
| `devices.rename` | `devices.manage` | flag on; the audit target is the `enrollmentId` (#472) | mutation |
| `devices.revoke` | `devices.manage` | flag on; revokes the enrollment's credential and deletes its push address, or voids a pairing in progress; the audit target is the `enrollmentId` (#472) | mutation |
| `devices.setPolicy` | `devices.manage` | flag on; `read-only` is the only policy served; changes the enrollment's `policyRevision`; the audit target is the `enrollmentId` (#472) | mutation |
| `devices.setMode` | `devices.manage` | flag on; the mode alone, keeping the artifact-body grant read in the same transaction; otherwise as `devices.setPolicy`; never a device credential's; the audit target is the `enrollmentId` (#476) | mutation |
| `devices.pairClaim` | `mobile.pair` | a device's pairing credential only, never a `Permission`; the pairing is the one that credential belongs to; a second claim, another workspace or an expired pairing voids it, and so do three failed proofs (#472) | mutation |
| `devices.pairStatus` | `mobile.pair` | a device's pairing credential only; without `proof` a poll, which after confirmation returns a single-use, sixty-second nonce and never a credential; with `proof`, the confirmed device key's signature over the pairing, enrollment, workspace and nonce, delivers the device credential once and revokes the pairing credential; three failed proofs void the pairing; delivery and each failed proof are audited by the model (#472) | — |
| `mobile.session` | `mobile.read` | an enrolled device's credential only, never a `Permission`; flag on; who the packet is for, the device's scope and what this daemon serves (#472) | — |
| `mobile.runs` | `mobile.read` | an enrolled device only; runs within the device's scope, newest first, as ids, statuses and times (#472) | — |
| `mobile.run` | `mobile.read` | an enrolled device only; one run within the scope with its steps and artifact references; a run outside the scope is `RUN_NOT_FOUND` (#472) | — |
| `mobile.attention` | `mobile.read` | an enrolled device only; what waits within the scope and the `inputs.list` count of it, never a question, an option or an answer (#472) | — |
| `mobile.artifact` | `mobile.read` | an enrolled device only; the artifact must belong to the run named and the run must be in scope, else `ARTIFACT_MISSING`; text only for allowlisted types (#472) | — |
| `mobile.fileStat` | `mobile.read` | an enrolled device only; with the `remote-files` flag on too; an artifact or media ref whose run is in the device's scope, else `ARTIFACT_MISSING`; name, type and size, and a content hash only with the enrollment's body grant (#2548) | — |
| `mobile.filePiece` | `mobile.read` | as `mobile.fileStat`; at most 256 KiB of the version named, only with the enrollment's body grant (else `AUTH_FORBIDDEN`) and for allowlisted types; every check is made for every piece (#2548) | — |
| `mobile.watch` | `mobile.read` | an enrolled device only, over `/socket` only; starts the connection's one `mobile.invalidated` feed; each invalidation is checked against the device's scope as it is sent; counted as a read (#472) | — |
| `mobile.renew` | `mobile.read` | an enrolled device only; without `proof` a single-use, sixty-second nonce and never a credential; with `proof` the challenge is spent, and only the enrolled device key's signature over it rotates the credential; six a minute (#472) | mutation |
| `mobile.pushRegister` | `mobile.read` | an enrolled device only; flag on; stores that device's own push address in `device-push.json` and writes nothing else; the audit target names no token (#475) | mutation |
| `mobile.pushUnregister` | `mobile.read` | an enrolled device only; flag on; removes that device's own push address (#475) | mutation |
| `mobile.catalog` | `mobile.read` | an enrolled device whose policy is `commands` only (else `AUTH_FORBIDDEN`); the kinds served (`answer`, `cancel`) and an empty, reserved launch list; counted as a read (#476) | no |
| `mobile.commandPrepare` | `mobile.read` | a `commands` device only; read-only presentation of one command within the device's scope, with a single-use nonce when it can be confirmed; every gate `answer` is `not-available` with no options and no nonce; thirty a minute (#476) | no |
| `mobile.commandSubmit` | `mobile.read` | a `commands` device only; the confirmation key's signature over the command and the nonce, the presentation unchanged, the catalog, then #474's keyed cancel authorized by the device's own credential (its `mobile.command` grant and scope), rechecked under the run's lease; a gate `answer` is never applied (an earlier build's recorded answer only reads its receipt); `launch` refused `not-available`; ten a minute (#476) | mutation |
| `mobile.commandGet` | `mobile.read` | an enrolled device only, its own commands only; never claims, applies or recovers; counted as a read (#476) | no |
| `peers.participants.list` | `runs.read` | the run, whose root's collaboration scope is read; only with the `peer-collaboration` flag on and a peer service; participants with presence, delivery mode, generation and queue figures (`null` when unknown), no credentials, sessions or content (#377) | — |
| `peers.messages.list` | `runs.read` | as `peers.participants.list`; metadata and per-recipient delivery state, never bodies; a participant filter outside the scope answers an empty page (#377) | — |
| `peers.messages.get` | `runs.read` | as `peers.participants.list`; one message with its body; a message outside the scope answers `PEER_NOT_FOUND` as an unknown id; artifact references only with `artifacts.read`; for a restricted credential, only those whose artifact the store places in a run the caller can read, and whose claimed run (if any) the caller can also read; `artifactRefCount` stays the message's own, so a withheld reference is counted, never named (#377) | — |
| `peers.messages.cancel` | `runs.control` | the run and, separately, its tree's root, whose whole mailbox it changes; only with the `peer-collaboration` flag on and a peer service; cancels, as an operator, every delivery of the message not yet received (`PEER_STATE` when none is); a message outside the scope answers `PEER_NOT_FOUND` as an unknown id; the answer is the message's metadata, never its body (#377) | mutation |
| `peers.steer` | `runs.control` | the run the step is in; only with the `peer-collaboration` flag on, a peer service and control; an operator's guidance into the running turn of a step this daemon drives whose node opted in to steering, through the engine's live delivery (the same bounds and audit as a peer's steer request); `RUN_STATE` for a step not running here; never a second prompt (#1854, 2.103) | mutation |
| `peers.bridge.participants` | `runs.control` | the delegated run; only with the `peer-collaboration` flag on, a peer service and control; the delegated run, whose tree's collaboration scope the parent daemon's bridge (#376) reaches; its participants and their grants as the bridge mirrors them, and of the mirrors only the caller's own, no credentials, sessions or content (2.102) | — |
| `peers.bridge.mirror` | `runs.control` | as `peers.bridge.participants`; registers a mirror (`bridged`) of a parent-side participant in the bridged group, owned by the caller and bound to the delegated run, its grants no wider than asked; an origin another bridge already mirrors answers `PEER_NOT_FOUND` (2.102) | mutation |
| `peers.bridge.closeMirror` | `runs.control` | as `peers.bridge.participants`; closes one of the bridge's mirrors; `runs.control` alone is not enough: any participant that is not a mirror the caller registered for this run (another principal's mirror included) answers `PEER_NOT_FOUND` as an unknown one (2.102) | mutation |
| `peers.bridge.claim` | `runs.control` | as `peers.bridge.closeMirror`; claims a mirror's deliveries, bodies included, for the parent to forward; the bridge's poll, so not audited each pass: its `confirm` or `release` is (2.102) | — |
| `peers.bridge.confirm` | `runs.control` | as `peers.bridge.closeMirror`; confirms a claim once its copies are admitted on the parent (2.102) | mutation |
| `peers.bridge.release` | `runs.control` | as `peers.bridge.closeMirror`; releases a claim the parent could not forward (2.102) | mutation |
| `peers.bridge.send` | `runs.control` | as `peers.bridge.closeMirror`; sends as a mirror under its own grants, keyed `bridge:<original id>:<recipient id>` so a repeat is replayed, never doubled; for a message that came back after a lost answer the parent first asks whether the key of a release before 0.12 is held, with a message from the mirror to itself, which is always refused, so the audit then has one `refused` more (2.102) | mutation |
| `peers.bridge.counterparts` | `runs.control` | as `peers.bridge.participants`; the forwarded copies that the caller's own mirrors sent, each with the original and the recipient its key names, from the scope's first 10,000 messages and at most 10,000 entries, so a restarted parent translates replies again (2.102) | — |
| `peers.join` | `peers.participate` | the run, and `runs.control` on it (for a restricted principal, on its tree's root too); only with the `peer-collaboration` and `coordinator` flags on, a peer service, a coordinator service and control; registers the calling coordinator thread as a principal participant (binding `principal`, delivery `pull`) in groups the scope's step participants already use, as the thread's owner; made only as an approved coordinator action (`via`), so a direct call answers `PEER_UNSUPPORTED`; a thread that is not the caller's own open one answers `PEER_NOT_FOUND` as a missing participant (#1890, 2.104) | mutation |
| `peers.send` | `peers.participate` | as `peers.join`; one message from the thread's participant to peers it shares a group with, never `steer`, under the action's idempotency key; the participant is derived from the caller and the action's thread, never named (#1890, 2.104) | mutation |
| `peers.inbox` | `peers.participate` | the run, and `runs.read` on it; as `peers.join`'s flags and services; the coordinator's read for one of its owner's open threads: the thread participant's received, unacknowledged messages again (same ids, flagged `redelivery`), or when there are none its next waiting messages, which become `received` before it answers; with the verified sender, the peers it can see and a fixed notice that their text is data (#1890, 2.104) | — |
| `peers.ack` | `peers.participate` | as `peers.inbox`; acknowledges the thread participant's received messages, which retires them from `peers.inbox`; idempotent (#1890, 2.104) | — |
| `coordinator.threads.list` | `coordinator.use` | workspace-wide; only with the `coordinator` flag on; the caller's own threads only, decided from the principal of the exact credential (#1880) | — |
| `coordinator.threads.get` | `coordinator.use` | as `coordinator.threads.list`; another principal's thread answers as one that does not exist (#1880) | — |
| `coordinator.threads.open` | `coordinator.use` | flag on; absent on `--read-only`; the thread's owner is the caller's principal, never a param; starts no process (#1880) | mutation |
| `coordinator.threads.close` | `coordinator.use` | flag on; absent on `--read-only`; the caller's own thread; idempotent (#1880) | mutation |
| `coordinator.send` | `coordinator.use` | flag on; absent on `--read-only`; the caller's own open thread; the message is journaled as the person's (#1880) | mutation |
| `coordinator.cancelTurn` | `coordinator.use` | flag on; absent on `--read-only`; the caller's own thread (#1880) | mutation |
| `coordinator.stop` | `coordinator.use` | flag on; absent on `--read-only`; stops only the caller's own work: closes the live sessions of the caller's threads and cancels their running turns, and ends the mandates the caller granted (#1894); another principal's are untouched and uncounted; threads stay readable (#1880, #1881) | mutation |
| `coordinator.tools.list` | `coordinator.use` | flag on; the caller's own thread; the tools the gateway offers that thread (#1880) | — |
| `coordinator.tools.call` | `coordinator.use` | flag on; absent on `--read-only`; the caller's own thread. Answered only for a coordinator session's own tool credential, never a person's: refused to every credential (`NOT_SUPPORTED`, `details.reason: "session-credential-required"`) until the stdio tool host's per-session token exists (#1855); the host session reaches the gateway in process (#1881). Writes wait on the action gate (#1885) | mutation |
| `coordinator.actions.list` | `coordinator.use` | flag on; the caller's own threads only; each action with its exact arguments, which an approval binds by digest (#1885) | — |
| `coordinator.actions.decide` | `coordinator.use` | flag on; absent on `--read-only`; the caller's own thread. Approving also needs the permission of the method the action calls (`runs.start`, `runs.control`, `inputs.answer`, `plan.write`), held by the deciding credential at the decision and again when the call is made; a caller without it is refused and nothing is recorded. The approval names the argument digest it approves. The call is made as the approver through the guarded table with `via` (#1885) | decision |
| `coordinator.mandates.list` | `coordinator.use` | flag on; the caller's own threads only; each mandate with its scope, what is left of it and its state, never the credential it was granted with (#1894) | — |
| `coordinator.mandates.revoke` | `coordinator.use` | flag on; absent on `--read-only`; the caller's own mandate; durable before it answers, and idempotent; it covers nothing from the next call on (#1894) | decision |
| `coordinator.watches.cancel` | `coordinator.use` | flag on; absent on `--read-only`; one watch of the caller's own thread (2.91). A person's call, never a tool the agent has. Under the thread's action lock, recorded as the owner's `watch.ended` (`cancelled`, a reason no agent or daemon may write) durably before it answers, and idempotent; a watch already ended or past its expiry is answered as it is. Its fires no turn was told of are dropped with it (#1895) | decision |
| `coordinator.daemons.list` | `coordinator.use` | flag on; answered by the coordinator service only; this daemon as the caller's narrowed discovery sees it, then each `coordinator.linkedDaemons` remote enrolled for the coordinator, read there with the coordinator credential that remote issued, under its own checks. Refused before any credential is sent when a linked daemon is not enrolled, its record or credential is missing, unreadable or expired, or its route or this workspace changed; fails closed on a lost connection (#1898) | — |
| `coordinator.relay.offer` | `coordinator.use` | `coordinator` and `coordinator-remote` flags on, beside the coordinator's linked daemons; only on `/socket` (`/rpc` answers `NOT_SUPPORTED`). Offers the calling connection as the app relay to the bundled daemon serving `target`, or withdraws it. The relay is a linked daemon only the caller's own coordinator threads may name or use, for as long as the connection and its credential last; it never takes a dialled link's id, another person's relay or this daemon itself, and a person may hold at most 4. It adds no listener (#1903) | — |
| `coordinator.relay.result` | `coordinator.use` | flag on, as above; only on `/socket`. Answers one `coordinator.relay.call` this connection's relay was sent and is still waiting for; anything else is `accepted: false`. Before each call the daemon checks the relay, its offering credential (still good, still holding `coordinator.use`) and the thread's owner again, and sends only `COORDINATOR_RELAY_METHODS`; every session checks, through the relay, the offered store and exactly the `coordinator` preset for `coordinator-<workspace id>` (#1903) | — |
| `coordinator.relay.credential` | `permissions.grant` | additionally `config.write` and `coordinator.use`; `coordinator` and `coordinator-remote` flags on; token authentication; absent on `--read-only`. Answered by the app's bundled daemon to the app's own credential: `{ coordinator }` issues a fresh `coordinator` preset credential for `coordinator-<coordinator>` (another daemon's workspace id, never this one's), labelled as the issuer's relay credential, ending within 12 hours and never after the issuer's own; `{ revoke }` revokes only such a credential this issuer was issued. The issuer needs an unrestricted scope and every grant the preset issues, read from its credential before anything happens and again inside the issuing transaction. The token is answered once and kept nowhere on the daemon (#1903) | mutation |
| `triggers.list` | `triggers.read` | workspace-wide; only with the `feedback-triggers` flag on and a triggers source; a page of bindings with their state, source health, intake counts and lane counts; at most 256 KiB an answer; read from the stores alone, never writes (#1852) | — |
| `triggers.get` | `triggers.read` | as `triggers.list`; one binding with a page of its lanes, recent batches, dispatch receipts and effects, every list capped and its omissions counted; never reviewer text, secret ids or command lines (#1852) | — |
| `intake.list` | `triggers.read` | workspace-wide; only with the `feedback-triggers` flag on and an intake source; one binding's observations in journal order, paged by `observationSeq`; envelopes only, never the text or where it is kept; moves no consumer cursor (#1852) | — |
| `intake.get` | `triggers.read` | as `intake.list`, one observation; with `payload: true` also needs `artifacts.read` on the caller's current credential, checked before any text is read and again after it is read, just before it is answered, else refused; the text goes only with the requested observation of the requested binding, verified against its content digest, and only if one snapshot of both, read after the text and as the last await, shows the binding at the same generation and the observation unchanged; the text is untrusted data (#1852) | — |
| `triggers.setEnabled` | `triggers.manage` | workspace-wide; only with the `feedback-triggers` flag on and a triggers control source; absent on `--read-only`; pauses or resumes a binding by compare-and-swap at the revision the caller read (else `REVISION_STALE`, nothing written or cancelled), on the binding store's rules (an enrolling binding, or any suspended one, is refused, so a suspension is never replaced by a pause); `cancel` (pause only) is refused before any write unless the daemon can list and cancel the binding's runs as its trigger principal; after the pause is durable it cancels exactly the runs the lanes held, of batches sealed at or before that revision, and only if the binding is still paused at the pause's revision; the audit target is the `bindingId` (#1852) | mutation |
| `triggers.settleEffect` | `triggers.manage` | as `triggers.setEnabled`, and only with a source that can settle; stops one push or comment of the binding that its lane left open for a person, only while it is the one its batch waits for and for the reason the caller was shown (else `REVISION_STALE`, before anything is read from GitHub or written); the daemon then reads that one effect from GitHub, never sending it whatever the current authority allows, and an effect that read decides keeps that outcome; otherwise it is recorded `failed` with `settled-by-person` and never sent again, without claiming it was not applied; it may wait for a publishing cycle, so `triggers.manage` is asked again on the caller's current credential when its turn comes, after GitHub was read and, under the outbox's lock, as the stop is written; a caller who lost it is refused, and what the read proved meanwhile stays recorded as the daemon's own reconciliation, with any follow-on left to the next cycle; a missing publish token does not prevent it; the batch's summary comment, another effect, may be posted after it; refused while another process holds the dispatch lease; the audit target is the `bindingId` (#454) | mutation |
| `evals.suites.list` | `runs.read` | flag `evals` on; a suite only when the workflow scope has every workflow it names; a file that is no suite, and a suite for a template on its own, only for a scope of every workflow and run; suite files are untrusted text, bounded when read (#2474) | — |
| `evals.experiments.list` | `runs.read` | flag `evals` on; an experiment only when the workflow scope has every workflow it runs, and with run scope `owned` only one the caller started; a damaged journal is named only to a scope of every workflow and run (#2474) | — |
| `evals.experiments.get` | `runs.read` | as `evals.experiments.list`; one the caller may not see answers as one that does not exist (#2474) | — |
| `evals.trials.list` | `runs.read` | as `evals.experiments.get`; a grade's reason, which may quote an artifact, is withheld without `artifacts.read` (#2474) | — |
| `evals.plan` | `runs.start` | flag `evals` on; absent on `--read-only`; a person's: refused to the coordinator, a hook and a dashboard session by the route, and to a credential whose scope is only the runs it started (a bot, a trigger, another daemon), whatever it holds; the suite in the workflow scope as in `evals.suites.list`; writes nothing; names each judge's agent, its model and the artifacts it would be sent (#2474) | — |
| `evals.start` | `runs.start` | as `evals.plan`; refused with `REVISION_STALE`, and nothing started, unless the suite, its trial count, the workflow versions, the judges and the configuration generation are those of the plan the caller was shown; the caller's credential is checked again just before the experiment is recorded, and again before each trial, which is the caller's own run; the audit target is the `experimentId` and `suiteId` (#2474) | mutation |
| `evals.cancel` | `runs.control` | as `evals.plan` by who may call; an experiment the caller may see, whoever started it, as `runs.cancel` lets an operator stop another's run: it discloses nothing and only ends spending; the audit target is the `experimentId` (#2474) | mutation |
| `evals.regrade` | `runs.start` | as `evals.plan` by who may call, and only the principal who started the experiment, who was shown its judges and allowed what they are sent; finished trials of an ended experiment, each at the round the caller read (else `REVISION_STALE`); asks the experiment's own judges, on the caller's authority, checked before each trial and before each send; the audit target is the `experimentId` (#2474) | mutation |
| `evals.suites.get` | `config.write` | also `config.read`; flag `evals` on; absent on `--read-only`; a person's, as `evals.plan`; one regular file directly in the workspace's own `evals/`, never through a link, at most 512 KB; a suite only in the workflow scope as in `evals.suites.list`; refused, naming the input and never its value, while the file holds a value for a protected input; a file that cannot be parsed is refused without quoting it (#2476) | — |
| `evals.suites.choices` | `config.write` | as `evals.suites.get` by who may call; names only: the workflows in scope, prompt templates, packs, agents with their configured model, roles (#2476) | — |
| `evals.suites.check` | `config.write` | as `evals.suites.get` by who may call; at most 512 KB; writes nothing; describes a workflow only when it is in scope, and a protected input without its default (#2476) | — |
| `evals.suites.save` | `config.write` | as `evals.suites.get` by who may call; a file name only, in the workspace's own `evals/`; under the configuration's writer lock, refused with `REVISION_STALE` unless the file's bytes are those the caller read, and a new file never replaces one; both the suite in the file and the new one must be in scope; a value for a protected input is refused and not written; the caller's credential is checked again just before the write; the audit target is the `file` (#2476) | mutation |
| `evals.cases.fromRun` | `runs.read` | also `artifacts.read`; flag `evals` on; absent on `--read-only`; a person's; a run the caller may see; made from the run's public log, so a protected input is named and never copied; writes nothing (#2476) | — |
| `hooks.list` | `config.read` | flag `hooks` on; workspace-wide, like `config.get`; ids, scope, events, matcher, handler kind, trust state and the last delivery by fixed code, never a command, address, key or hook output (#1938) | — |
| `hooks.get` | `config.read` | as `hooks.list`, for one hook by reference; `hook: null` for none (#1938) | — |
| `hooks.trust` | `hooks.trust` | flag `hooks` on; absent on `--read-only`; owner preset only; without `reviewed` answers the review and trusts nothing, with it trusts exactly that or `REVISION_STALE`; audited by the act itself with the reference and digests only (#1944) | — (the act audits itself) |
| `hooks.revoke` | `hooks.trust` | as `hooks.trust`; ends trust at once; audited with the reference only (#1944) | — (the act audits itself) |
| `hooks.test` | `hooks.trust` | flag on; absent on `--read-only` and on a daemon without an authoritative writable-roots resolver (`orrery serve` has one wherever it wires live dispatch, #1944); a missing or failing resolver is `HOOK_REFUSED` (`writable-roots-unavailable`) before anything starts; runs the real program, which may have external effects; runs a trusted hook once through the delivery's checks, runner and containment and applies nothing; a recorded event only from a run the caller may read; answers fixed codes and ids only; the audit target is `hookRef` (#1944) | mutation |
| `hooks.deliveries.list` | `config.read` | flag on; a delivery in a run only for a caller that may read the run, a plan's or memory journal's only for one that reads every run; ids and fixed codes only (#1944) | — |
| `hooks.deliveries.retry` | `hooks.trust` | flag on; absent on `--read-only`; a `failed` delivery with an attempt left, in a run the caller may read, back to `pending` under its `deliveryId`; the audit target is `deliveryId` (#1944) | mutation |
| `ui.catalog` | `ui.read` | only with the `agent-ui` flag on; the fixed registries a view may be made of (component kinds, data sources with the method and grant each reads through, limits), the same for every caller; reads no store (#1965) | — |
| `ui.views.validate` | `ui.read` | only with the `agent-ui` flag on; runs the validator a save runs over the spec in the params and answers its issues; the spec is untrusted JSON, bounded before it is read; writes nothing and reads no store (#1965) | — |
| `ui.views.list` | `ui.read` | only with the `agent-ui` flag on, on a token daemon; the caller's own views only, decided from the credential's principal and never from params; another principal's view answers exactly as one that does not exist and is never listed (#1967) | — |
| `ui.views.get` | `ui.read` | as `ui.views.list`; one revision's spec, validated again on the way out, and the view's history; never resolved data (#1967) | — |
| `ui.views.save` | `ui.propose` | flag on; absent on `--read-only`; the spec is validated before anything is written; a new view is the caller's, a revision is appended only to a view the caller owns and only over the revision it read (`expectedRevision`); the daemon records the author from the call it verified (a `person` only when the credential holds `ui.manage` and the call came over HTTP or a socket, an `agent` otherwise, with the credential id) and takes none from the params, which refuse a key that names an author, a surface or a route; a save never moves the current revision; a revision may name open comments of that same view as addressed (`addresses`, #1972), which resolves none; the audit target is the `viewId` when the call names one (#1967) | mutation |
| `ui.views.activate` | `ui.manage` | flag on; absent on `--read-only`; the person's own decision, refused to a caller that may only propose before the view is looked for; over a view the caller owns; makes a revision the caller holds current, which keeps a draft; the audit target is the `viewId` (#1967) | mutation |
| `ui.views.pin` | `ui.manage` | flag on; absent on `--read-only`; the person's own decision, refused to a caller that may only propose before the view is looked for; over a view the caller owns; pins, which keeps a draft; the audit target is the `viewId` (#1967) | mutation |
| `ui.views.unpin` | `ui.manage` | flag on; absent on `--read-only`; the person's own decision, refused to a caller that may only propose before the view is looked for; over a view the caller owns; unpins; the audit target is the `viewId` (#1967) | mutation |
| `ui.views.rename` | `ui.manage` | flag on; absent on `--read-only`; the person's own decision, refused to a caller that may only propose before the view is looked for; over a view the caller owns; sets the title, one line under the spec's text rules; the audit target is the `viewId` (#1967) | mutation |
| `ui.views.delete` | `ui.manage` | flag on; absent on `--read-only`; the person's own decision, refused to a caller that may only propose before the view is looked for; over a view the caller owns; records the deletion, then rewrites the journal to drop the title, specs, notes and comments; a failed rewrite still answers success with `purged: 0` and is retried at the next start that is not read-only, so an acknowledged delete does not prove the text was erased; answers where copies may remain; the audit target is the `viewId` (#1967) | mutation |
| `ui.data.query` | `ui.data.read` | only with the `agent-ui` flag on; the viewer's grant, which a caller that holds `ui.read` and `ui.propose` alone does not have, and refused again below the guard to any call through the coordinator's gateway; names a view, a revision and optionally some of its bindings, never a source or params of the caller's own; answers only a view the caller owns (anyone else's, and an id that names nothing, are the same not-found); each binding is read by calling its source's method through this table again as the caller, so that method's own row, scope and filters decide every row and count, and a binding the caller may not read answers `forbidden` or `not-found` for that binding alone; results are an allowlist of typed fields, bounded in rows and bytes; 60 calls a minute a principal, then `UI_RATE_LIMITED` (#1968) | — |
| `ui.feedback.list` | `ui.read` | only with the `agent-ui` flag on, on a token daemon; the comments on one view the caller owns, decided from the credential's principal and never from params; another principal's view, and its comments, answer exactly as a view that does not exist; a proposer may read them (#1972) | — |
| `ui.feedback.add` | `ui.manage` | flag on; absent on `--read-only`; the person's own act, refused to a caller that may only propose before the view is looked for; over a view the caller owns; a comment on a revision the view holds and optionally on one node of that revision's spec (an id that names none is refused); the text is the caller's own, one bounded string under the spec's text rules, so nothing invisible is stored or later read by an agent; the daemon records the author as the person from the call it verified, with the credential id, and no params say otherwise; the audit target is the `viewId`, never the text (#1972) | mutation |
| `ui.feedback.resolve` | `ui.manage` | flag on; absent on `--read-only`; the person's own act, refused to a caller that may only propose before the view is looked for; over a view the caller owns; resolves one open comment of that view by its id; only this call resolves a comment: a revision that says it addresses one (`addresses` on `ui.views.save`) marks it and leaves it open; the audit target is the `viewId` and the `feedbackId` (#1972) | mutation |
| `subscribe` | any authenticated principal | a run-scoped stream needs `runs.read` and the run; each notification is checked separately | — |
| `unsubscribe` | any authenticated principal | only the caller's own connection's subscriptions | — |
| `maintenance` | `daemon.maintenance` | workspace-wide | mutation |
| `maintenance.runtime` | `daemon.maintenance` | exact workspace/instance/PID | mutation |

`hello` is not a substitute for per-resource authorization. It reports which methods a
principal may call, but each call is still checked against the specific resource it names.

Without `artifacts.read`, `runs.get.artifacts` and each `inputs.list` entry's `artifacts`
are empty, as are each step's `inputArtifactIds` and `outputArtifactIds`. Input visibility
and waiting counts still follow run scope. `runs.events` and raw
`event.appended` delivery omit `artifact.*`, `step.inputs`, and `plan.signals.rejected`
events, which carry artifact data, metadata or references. This applies even to an
unrestricted run scope, and covers live delivery and replay. Event pages retain their
scan cursors and `lastSeq`; clients must follow those cursors even when a filtered page
is empty. Sequence gaps do not contain artifact content.

`search` (#255) scans only what those reads would return to the caller. A caller whose
scope is limited to some runs searches one run it names, authorized before the scan;
without a `runId` it is refused, because walking the store and checking runs one by one
would let hidden runs spend its deadline and change which visible hits it gets and whether
the answer says it was cut short. Hidden runs are never opened, and a hit is never reported
from one. The deadline is cooperative: a storage read in flight finishes. Without `artifacts.read` it reads no
artifact bodies and skips the artifact events listed above. Artifact text is redacted the
way `artifacts.get` redacts it before it is matched. Identifier fields are not searched.

Lifecycle events remain visible, with `step.started.inputArtifactIds` and
`step.completed.result.artifactIds` emptied. `journal.list` omits artifact IDs from
entry and entity origins, empties work-item `produced` maps (including updates and their
summaries), and withholds `signals.rejected` entries. Journal page cursors, `hasMore` and
`lastSeq` are retained too. Other plan views and folded notifications carry no
schema-defined artifact IDs. These projections cover explicit schema fields, not arbitrary
artifact-like strings in user-authored values. They copy outbound data only: authoritative
run/journal history and results for authorized artifact readers remain unchanged.

### Notifications

Every notification is checked against the receiving principal's grants, as they stand at
that moment, before it is written to the socket:

| Notification                                                                                   | Needs                                                  |
| ---------------------------------------------------------------------------------------------- | ------------------------------------------------------ |
| `run.changed`, `step.changed`, `agent.update`, `input.opened`, `input.answered`, `input.invalidated`, `event.appended` | `runs.read`, and the run visible                       |
| `peers.changed`                                                                                | `runs.read`, and the run it names visible: the root on a store-wide subscription, the subscribed run on a run-scoped one (only with the `peer-collaboration` flag on) |
| `agent.changed`                                                                                | `agents.read`                                          |
| `config.changed`                                                                               | `config.read`                                          |
| `plan.changed`                                                                                 | `plan.read`, and the plan in the plan scope            |
| `workflows.changed`                                                                            | `workflows.read`, and the workflow in scope            |
| `memory.changed`                                                                               | `memory.read`, and the change touched a shared entry or the caller's own (only with the `project-memory` flag on) |
| `coordinator.changed`, `coordinator.update`                                                    | `coordinator.use`, and the thread is the caller's own (only with the `coordinator` flag on) |
| `triggers.changed`                                                                             | `triggers.read` (only with the `feedback-triggers` flag on) |
| `evals.changed`                                                                                | `runs.read`, and the experiment visible as in `evals.experiments.list` (only with the `evals` flag on) |
| `hooks.changed`                                                                                | `config.read` (only with the `hooks` flag on) |
| `dashboard.invalidated`                                                                        | Sent only after `dashboard.watch` or on a dashboard session's event stream, never by `subscribe`. Each one stands for a notification above and needs what that one needs: `runs.read` and the run visible, or `agents.read` (only with the `daemon-dashboard` flag on) |
| `dashboard.signin.changed`                                                                     | `config.read`, what `dashboard.signin.pending` needs. Sent only by a daemon that answers that read (the `daemon-dashboard` flag on, token authentication, not `--read-only`), and only on a store-wide `subscribe`; never on a dashboard session's event stream. Names no request: no code, listener, address or count (2.106, #2018) |
| `coordinator.relay.call`                                                                       | Never by `subscribe`: sent only on the connection that offered an app relay, to that connection's principal while its credential holds `coordinator.use` (only with the `coordinator` flag on, 2.90, #1903) |
| `ui.changed`                                                                                   | `ui.read`, and the view is the caller's own (only with the `agent-ui` flag on) |
| anything else                                                                                  | withheld                                               |

A device credential is sent none of these, whatever the table says. With the
`mobile-companion` flag on, a device that called `mobile.watch` is sent `mobile.invalidated`
instead: see [Mobile feed, renewal and rate limits](#mobile-feed-renewal-and-rate-limits).

`dashboard.invalidated` (experimental `daemon-dashboard` flag, #2007) is the one notification a
`subscribe` never sends. A connection that called `dashboard.watch` is told which dashboard
collection to reread and nothing of what it holds: the params are a collection name, at most a
run id and that run's event position, and a fixed word. The daemon derives each from a run,
step, ask or agent notification and makes that notification's own check above, for the
watching principal, twice: before the watch holds anything of the change, and again
immediately before the frame is written. An `overview` or `agents` invalidation a run caused
needs that run visible too. The credential is read again before every frame. A revoked or
expired one closes the connection as above; one whose permissions or scope changed, narrower
or wider, gets a single `session` invalidation and the watch ends, so nothing held under the
old grant is sent under the new one. Invalidations are coalesced to one per collection and run
a second, and nothing is sent because time passed.

A change the watching principal may not see changes nothing about its watch. It is refused by
the first check, under the grants the watch was opened with, and leaves nothing behind for
that watcher: no entry held, no count toward a limit, no timer, no read of its credential and
no frame. A watcher holds changes for at most 256 runs, and only changes that passed its own
check are counted; past that the watch ends with `overflow`, and a connection holding more
than 1 MiB of unread frames ends its watch the same way. So a watch overflows only on work its
own reads show. Changes no watcher has been asked about yet wait in one intake for the whole
daemon, at most 4096 runs. That intake belongs to no watch: a run that finds it full is put to
no watcher, no frame is sent for it and no watch ends, so a watch cannot show how busy the
rest of the daemon is. The cost is the change itself: it is announced to nobody, whoever
could have seen it.

## Resource isolation

- **Runs inherit from their root.** A child run, along with its steps, events, artifacts,
  gates and claims, is visible exactly when its root run is visible. There is no other
  inheritance path, and a linked id grants nothing on its own.
- **Ownership** is recorded when `runs.start` creates a root run. That happens at the run's
  `run.created` event, not when the call returns, so a caller can watch its own run from the
  first step. Runs started before authentication existed, or started by a CLI, have no
  owner. Only principals whose `runs` scope is `"all"` can see them. Missing ownership always
  narrows access and never widens it.
- **A resource the caller cannot see gets the same response as one that does not exist.**
  The code, message and details are identical. Lists come back empty rather than refused. A
  subscription to an invisible run succeeds with `replayed: 0` and delivers nothing.
  `WORKFLOW_NOT_FOUND` omits the `known` list for a principal with a workflow allowlist.
- **Restricted lists are filtered before they are read (#367).** For a principal whose scope
  is restricted, `runs.list`, `inputs.list`, `claims.list` and a store-wide `artifacts.list`
  are filtered inside the read model, by the same root rule, before a run's log is read and
  before anything is counted or paged. The guard keeps each run's workflow, parent and
  dry-run flag in memory, learned from the run's `run.created` line, so once a run is known a
  restricted list reads only the logs of the runs its caller can see (an `inputs.list` naming
  a run it cannot see reads nothing). Every run let through is judged again once the rows are
  built, against one read of ownership; if ownership changed meanwhile, the list is read
  again, and after three tries the call fails closed with a retryable `RUN_STATE` that returns
  nothing it read. A store-wide
  `artifacts.list` leaves out dry runs' artifacts, as it did before; asked for by run, they
  are listed. Eval trials (#2465) are left out for every caller, restricted or not, unless asked
  for or named; `runs.start` refuses a caller's own `evalTrial`. Only a method table that never applies the scope is filtered after the fact, as
  before: slower, never wider.
- **Artifact path protections are unchanged.** The guard only decides whether
  `artifacts.get` runs at all. The read model still serves bodies from the store, never from
  a caller-supplied path.

### A run's files as bytes

`files.stat` and `files.read` (#2534, incubating flag `remote-files`) send what `artifacts.get`
declines, a picture or a PDF, in pieces of at most 1 MiB.

- **Every piece is authorized.** Each is a call of its own: the credential, `artifacts.read` and the
  artifact's run are checked again, and so is the withholding of a run whose sensitive history
  still needs migration. A credential revoked between two pieces gets no further piece. Bytes the
  daemon holds in memory between pieces are reached only after those checks, and only while the
  store still has the same file they were read from.
- **A ref names a run or a record of one**, so the run it belongs to is always known. A ref to
  something the caller may not see answers as one that names nothing. Only a ref to a file in a run's
  workspace has a path, and it has rules of its own (below).
- **Protected values are replaced in text**, over the whole file before it is cut into pieces, so a
  value that lies across two pieces is replaced too. The values are read again on every call: one
  protected since the last piece changes the file's hash, and the next piece is refused
  (`FILE_CHANGED`) rather than sent from the earlier copy.
- **A file that is not text is searched, not redacted.** If it contains the UTF-8 bytes of a protected
  value it is not sent at all. **An encoded value is not found:** in a compressed stream (as in most
  PDFs and every compressed archive), encrypted, in UTF-16, or as base64 or hexadecimal. Nor is a value of
  several lines, such as a private key, found where its line ends are written otherwise: as `\n` in JSON, or
  as CRLF. A value drawn in a picture is not found either. Treat a file from a run as something its readers may see in full.
  A very short value, such as one digit, is found by chance in almost any file, which withholds it.
- **The media type of what a client displays is held to the first bytes.** A script that its producer
  calls a picture is sent as `application/octet-stream`. The check does not show that a picture is
  well formed, and any other type is the producer's word.
- **A picture or recording an agent returned** (#2536) is named by its run and its id in that run's
  log. Another run's id answers as one that names nothing, also when both runs kept the same bytes.
  It is searched for protected values when it is kept and again when it is read.

### A file in a run's workspace

A workspace ref (#2539, protocol 2.195, incubating flag `remote-files`) names a run and a path in the
folder it works in, or a step and a path in the folder that step's agent worked in. The caller picks
the path, so this is held tighter than a file a run recorded. It only reads: nothing writes or
uploads. What may be listed is [below](#the-files-of-a-run-as-a-list).

**Who.** `runs.read` and `files.read`, and the run, asked again on every piece. Only over `/rpc` and
`/socket`: a dashboard page, a hook and the coordinator are refused whatever they hold. A daemon run
with `--unauthenticated-loopback` serves none, since it has no caller to write down.

**One refusal.** A path outside the workspace, one that a link leads out of it, one of Orrery's own
files, a folder, a FIFO, a device, a file the daemon's account may not read, a path with nothing there,
a run that does not exist and a run the caller may not see are all answered `FILE_NOT_FOUND`, with the
same words and no details. A refusal of a path is given only at whole quarters of a second after the
call, so a quick look and a longer one take the same time. A look that takes longer than that, such as
one through a large store for a hard link, shows as one step more: the time is coarse, not constant.
The audit log has the reason. Whether the workspace itself is there is looked at before the path, so
`gone` is the same for every path in it.

**Contained by what was opened.** Where the file is, is decided on the host from the file that was
found, never from a path checked earlier:

| Host | How | What is left open |
| --- | --- | --- |
| Linux | The path is looked up from the open workspace folder without opening what it finds; the kernel says where that file is; that same file is then opened and copied. A link swapped at any moment is judged by where it led. | A hard link to a file outside is a name in the workspace like any other, and is served, unless it is one of Orrery's own files. So is a folder mounted into the workspace. |
| An SSH host with `python3`, on Linux | The same, by Orrery's helper on that host. | The same. |

**On any other host no workspace file is served**, `NOT_SUPPORTED` for every path, before the path is
looked at: a daemon on macOS or Windows, and an SSH host that is not Linux or whose `python3` cannot run
the helper. A file is opened there by its path only (SFTP, and Node outside Linux), so a link swapped in
and out again around the open would send a file from outside the workspace, and no check before or after
shows it. The run's artifacts and pictures are not affected.

**Orrery's own files are never served**, wherever a workspace has them: `auth/`, the configuration
under every name Orrery reads, the permission file, the whole store (its `work/` and `program/`
folders too, where shipped workflows have agents write; what a run recorded there is an artifact), and
the folder for copies. They are known by path, by device and inode, and through a hard link, for which
the refused folders are looked through; a file with a second name is refused when they hold more than
100,000 entries or cannot be read. On an SSH host the same paths are refused there. **So is a file the
configuration names in one of these fields**, on every host: `identityFile` of an SSH host, of a remote and of
its `jump`; `credentialFile` of a remote; `credentialFile` or `keyFile` of `mobile.push`; and `path` of a
secret with `provider: file`. The key that `--dashboard-tls-key` names is too. A path leads to
the file its reader opens, also through linked folders: `~/` is the daemon's home folder, for `ssh` only, and
a secret's path is the one on the host it is bound to.
They are taken from the configuration in use when the file is asked for; a version that was given before
can still be read to its end. Not known: a hard link to a version of the configuration that Orrery has
since replaced, a secret those fields do not name, such as a key in `sshArgs`, in `~/.ssh/config` or in an
`identityFile` with a `%` pattern, a `.env` file, or a token in the address of a remote in `.git/config`,
a folder from inside the store that is mounted elsewhere, and the files of another Orrery setup in the
same workspace, which are ordinary files to this daemon.

**One version.** The file is opened once and copied whole, with its size, identity and times compared
before and after. One that changed is copied once more, and then refused as `FILE_CHANGED`. Every
piece comes from that copy, so a file that is rewritten or removed meanwhile does not mix in, and the
rest of a version still arrives. A copy is reached only through the ref it was made for: another run's
ref is refused though its file has the same hash. Not seen: a write through a memory map that was
already written to, a clock set back, and a network file system that reports times late.

**The copies** are in `$XDG_CACHE_HOME/orrery/workspace-files/` (`~/.cache` where it is not set), in a
folder for each store, outside the store and its backups. The folder is 0700 and each file 0600. It
holds at most 1 GiB, those being written included, the least recently used going first; a copy goes
half an hour after its last use, or two minutes after it once the file has a newer version, and all of
them when the daemon starts. What was prepared from a copy is not sent once the copy is gone.
A file that is written again and again (#2545) is copied for one question at a time, however many ask,
and at most four versions are kept besides its newest: a reader that is more than four behind, or stops
for two minutes, is told `FILE_CHANGED` and starts over. Another process of the same account, an agent included, can
read them there, as it can the workspace. Describing a file again does not copy it again while its
device, inode, size and both times, in nanoseconds, are those of the last copy, with the same limits
as above. A caller that says
which version it has (`knownHash`, protocol 2.199) is told only whether the daemon would send that one
under the values that are protected now. A hash it was never given gets it nothing: the answer is then
the one it would have had without it, and a run it may not see is refused as always.

**Protected values** are looked for in the whole copy before anything is sent, by the code and with the
limits of an artifact's. They are the values of the run the ref names. **Runs that share a folder**, as
all do with the `local` provider and as runs of one work item do in one worktree, share its files: who
may read the files of one reads what the others left there, and a value only another run protects is not
looked for.

**Audit.** Each file described or read is one record with the run, the path relative to the workspace
and the version's hash, never what is in it: one for each caller, the address and transport it came
from, file and version while the daemon runs, whichever method came first, and not one for each piece. One that is not sent or fails is
recorded the same way with why, and a refused path every time. Protected values are taken out of the
path. A caller refused for the grant or the run is recorded with the run alone.

### A file of a step another daemon ran (#2543)

A workspace ref to a step that this daemon delegated is read from the daemon that ran it. All of the
section above holds, with this difference in where the file comes from:

- **This daemon decides who.** Its own guard lets the caller see the run first, as for a local step.
  Until then nothing is asked of the other daemon, and a caller who may not see the run gets the answer
  of one that does not exist. The caller names a run and a step here. Which daemon ran it, and as which
  run, is what this daemon recorded for that attempt (`delegations/steps/` in the store), and nothing a
  caller sends changes it.
- **The other daemon decides again**, for this daemon's own credential: `runs.read`, `files.read` and
  the run, which must be one that credential may see. It judges the path in its workspace, refuses its
  own files, takes out what its run protects and writes its own audit log. It is not told which person
  asked here.
- **It must be the one that ran the step.** The connection is made as delegation makes one: the enrolled
  route, host keys and credential. The daemon must then name the workspace and the principal the run was
  admitted under, before any file is asked for. A remote enrolled since as another principal is refused.
- **This run's protected values are looked for too.** The other daemon does not know them all. The file is
  copied here whole, its hash checked, and searched as a local one before a piece of it is sent.
- **What a person is told** names the remote as this daemon's configuration does, with what to do about a
  missing method or permission. It has no address, no run id and none of the other daemon's words. A path it
  refuses is `FILE_NOT_FOUND` here, with the words of any refusal.
- **Both audit logs** have the read: here with the person, this run and the remote's name, there with
  this daemon's principal and the run there.

**What is left open.** The files are those of the remote run's workspace as it is now, which later work
there may have changed. Each time a file is described this daemon signs in to the remote again, and a
file that changed is copied again whole. An attempt from before the flag was on is found by its
delegation receipt, and not at all once that delegation started a second remote run. Nothing removes
the records.

### Files the desktop app keeps

With the same flag on, the app keeps the files it fetched in its own data folder (#2537) and, for a
daemon on another machine, fetches a run's artifacts and returned media before anybody opens them
(#2546). The daemon is asked about a file each time it is opened. When it cannot be reached:

- **A file opens only if this connection was given that very record before.** The connection is the
  saved profile or URL together with the workspace id the daemon gave when it connected, so the same
  address leading to another workspace opens nothing; until a daemon has said which workspace it is,
  as after the app restarts, the connection's last one counts. The file has to be here, and its SHA-256 is
  checked again as it is opened. It is shown with when the daemon was last asked about it.
- **It is asked about again when the connection is back.** If the daemon then refuses it, leaves it
  out or has another file there, it closes and is deleted here.
- **A permission withdrawn while the app cannot reach the daemon is not known to the app** until it
  reconnects. Until then a file it was given before still opens. To take files back from a computer
  that stays away, delete them there.
- **A refused credential, a removed connection, or a credential removed or replaced** deletes the
  files that only that connection held, and what is remembered of them. A copy that was made to open
  or drag out a file stays until the app clears up those older than a day, at its start and about hourly.
- **A file is given to a connection only if that connection brought it,** though the same bytes are
  kept once. Otherwise a daemon could name a hash and see from what is asked whether this computer
  has the file from elsewhere.
- What is remembered is in the cache's index (mode 0600, replaced whole): the file's name, type, hash
  and time, and digests of the connection, the workspace and the record. No host, run id or path. The
  files themselves are not encrypted.

### The files of a run, as a list

`files.list` (#2544, protocol 2.196, incubating flag `remote-files`) names the files of a run or of one
of its steps. It opens none: a file is judged again, on the file that is opened, when it is asked for.

**Who.** `artifacts.read` and the run. That lists what the run recorded: artifacts and what agents
returned. Files in the run's workspace are added for a caller who could also read them there
(`runs.read` and `files.read`, over `/rpc` or `/socket`). Anybody else gets `withheld: true`, whether or
not there are any, and the workspace is not looked at. A paired phone and a dashboard page do not have
the method.

**Which files of the workspace.** Never a listing of the folder. A file is on the list because an
agent's own file tool reported that it wrote it, or because git calls it changed or untracked, and not
ignored, since the commit that was recorded when the run began. Such a commit is recorded only for a
run in a checkout of its own (`workspace.isolateRoots`); for any other the first source is the only
one, and the answer says so. Each path must then pass the rules of a workspace ref on the host: inside
the workspace with links followed, an ordinary file this account may read, and none of Orrery's own.
One that does not is left out silently. On a host that serves no workspace file none is listed, and the
answer says so. Nor are the files of a step that another daemon ran: the paths that daemon reports
are its own, so none is looked for here, and the answer says that they are missing. A name that holds one of the run's protected values, or cannot
be sent as a path, is left out too, and the answer says that some names were.

The size on the list is the file's on the host, since nothing is opened. When a protected value is
taken out as the file is sent, the two sizes differ, and tell about how long the value is.

**git and a repository nobody vouches for.** An agent can write `.git/config`, and git runs programs a
configuration names. So git is never given the repository's configuration. It runs on the run's host,
in a new and empty environment, with a `GIT_DIR` made for the call that holds a configuration of
Orrery's, and it reads the repository's index and objects through that. No hook, filter, diff or
textconv driver, file system monitor, credential helper or pager is then known to it, and system and
personal configuration are off as well, but for the person's own ignore file. It takes no lock and
writes nothing in the repository. Submodules, and repositories inside the folder, are not looked into,
since git would read their configuration; the answer says that there are some. git is stopped after 20
seconds or 64 MiB of names. What is left open: git itself still parses the index and the objects,
which an agent can write.

**The cursor** may hold the name of a file that was left out, so it is encrypted with a key of the
running daemon, and bound to the run and step it was given for. No other is accepted.

## Gate decisions

Reading, listing, subscribing to or reconnecting to a run never answers a gate. The only way
to answer one is `inputs.answer`, and it requires all of the following:

- the `inputs.answer` permission, plus `permissions.grant` when the call includes `always`.
  That second check runs first, so a refused standing rule has no side effects;
- the exact open request, in a run the caller can see;
- if the caller passes `runId`, the request must belong to that run or one of its
  descendants. A mismatch gets the same response as an unknown request;
- the current state, which the control model checks under the run's lease. A gate that is
  already answered gets `INPUT_ANSWERED`, a run that has stopped waiting gets
  `RUN_NOT_WAITING`, and an unknown option gets `INPUT_OPTION_UNKNOWN`.

A restricted caller should pass `runId`. Without it, an already-answered request returns the
generic not-found instead of `INPUT_ANSWERED`, because the search would otherwise reach runs
the caller cannot see.

## Transports

### HTTP `/rpc`

Send `Authorization: Bearer <token>`. Authentication is decided from the headers alone; a
refused request's body is never read.

| Situation                                                     | Status | Envelope `error`                                           |
| ------------------------------------------------------------- | ------ | ---------------------------------------------------------- |
| No credential                                                 | 401    | `{ "code": "AUTH_REQUIRED", "message": "authentication required" }` |
| Malformed, unknown, wrong, expired or revoked credential      | 401    | `{ "code": "AUTH_INVALID", "message": "invalid credentials" }` |
| Credential in the URL (`?token=`, `?access_token=`, ...)      | 401    | `AUTH_INVALID`, as above                                   |
| Disallowed `Origin`, non-loopback `Host`, proxy bypass, non-https proxy | 403 | `{ "code": "AUTH_FORBIDDEN", "message": "not permitted" }` |
| Authenticated, but the operation is not granted               | 200    | `AUTH_FORBIDDEN`, with the request's `id`                  |
| Authenticated, but the resource is not visible                | 200    | The method's own not-found                                 |

Responses use the existing envelope, `{ "kind": "response", "id", "ok": false, "error" }`.
Transport-level refusals use `id: 0`, as other transport failures already do. 401 responses
carry `WWW-Authenticate: Bearer realm="orrery"`. No auth error ever has `details`. All invalid
credentials get one identical response; the reason appears only in the audit log.

`GET /health` is unauthenticated and always answers exactly `{ "ok": true }`.

With the experimental `daemon-dashboard` flag on, a token-mode daemon answers one more request
without a credential, on its TCP listener only and to a loopback peer only: the workspace
proof, `POST /link/proof` ([a hub's credential on a member](#dashboard-experimental)). Its answer
is a keyed value that only the holder of one of the daemon's credentials can check. It names no
workspace, and its response shape does not say whether a credential exists. A peer that is not
loopback, or that is a trusted proxy, is refused with 403, and past 60 proofs a minute across
every asker the answer is 429; neither reads the credentials file. With the flag off the path is
not found.

### Session toolsets `/session-rpc`

`POST /session-rpc` (#1855; experimental, for the `peers` toolset `peer-collaboration`) is the
one path a **session capability token** is taken on. Orrery issues such a token to the stdio
MCP server it hands an agent session that cannot take its tools over ACP
(`orrery mcp --toolset peers`), and only where the owner opted in (`experimental:
{ peer-stdio-shim: true }`). The agent starts that server, so the agent can read the token, and so
can any other process running as the same OS account (and a privileged user): the whole boundary, with where the token lives and what a leaked one adds, is in
[peer collaboration](peer-collaboration.md#the-stdio-shims-credential-boundary). A session
token is not a principal credential, and the agent still holds none:

- It is bound to one subject (for peers, one participant at one generation) and one toolset.
  It may call that toolset's methods (`session.tools.list` and, for peers, `peers.tool.call`)
  and nothing else. It is refused on `/rpc` and `/socket`, for any other method, and once it
  is expired or revoked. Every refusal is the same `401 AUTH_INVALID`, and the reason goes
  only to the audit log (`session.tool`).
- It is taken only from a loopback peer on the TCP listener, never through the tailnet ingress,
  never from a peer that is a trusted proxy (`trustedProxies`: a reverse proxy on loopback relays
  requests from elsewhere), never with a relay or client-address header (`Forwarded`, `Via`,
  `X-Forwarded-*`, `X-Real-IP`, `Tailscale-*` and the like), with no `Origin`, and only in
  `Authorization: Bearer`. The trusted-proxy rule looks at the socket address only, so if
  `trustedProxies` names the loopback address the shim connects from (`127.0.0.1`, or `::1` for a
  daemon bound to `::1` or `::`), a direct local shim request from that address is refused too.
  That is a fail-closed limitation of such a configuration: the shim cannot be used there, and the
  transport check is not relaxed for it.
- It lives ten minutes unless renewed. Its subject's next generation revokes it, and so does
  the subject's end (the participant closing). A peer token also ends with the session it was
  issued for: when the step puts that session back, even if the participant stays registered. A token handed to a shim before its session
  opens is provisional: until the open binds it to the generation that open reserved, it can
  list its toolset's tools and nothing else, it is not renewed, and it is revoked if the open
  fails or no listing comes. The session takes a listing made with the token as readiness: it
  shows that a process holding the bearer reached this endpoint, not which process that was, so
  it is not evidence of the shim's identity or isolation. The daemon keeps only its digest, in
  memory: a restart ends every token.
- It is handed over in `ORRERY_SESSION_TOKEN` or an inherited descriptor
  (`ORRERY_SESSION_TOKEN_FD`), never written to the workspace. The stdio server reads it once
  and removes it from its environment.
- It grants nothing by itself. Each peer tool call still checks the run owner's live
  `peers.use`, the participant's grant and its generation, exactly as on every other route.
- It is checked for the whole of a call, not only at its start. A call runs under a fence that
  aborts when the token is revoked (so a pending `inbox_wait` stops), and its answer, result or
  error, is released only if the token is still live for the same subject and generation when
  the call returns. Otherwise the caller gets the same `401 AUTH_INVALID` and nothing of the
  outcome (audit reason `revoked-in-flight`). A peer call's answer also goes only to the turn
  that was live when it arrived: if the step's turn changed meanwhile, the answer is refused.
- Its life is audited. Each token's issue, its binding to a generation and its end (with the
  reason: `generation-advanced`, `subject-ended`, `expired`, `daemon-stopped`) is a
  `session.token` record naming the token id, toolset, subject and generation, never the secret.
  `subject-ended` means the token ended with what it was issued for, not only that the subject
  closed: for a peer token, the participant closing, the step releasing the session the token was
  issued for, or that session's open failing, being cancelled or seeing no listing in time.
- It holds at the durable write too. Every mailbox event a peer call writes is checked under the
  journal's lock, beside the run's lease, against the call's token (still live for the same
  claims: not revoked by id, subject or generation, and not expired) and its captured turn
  (still the live one). A write already under way when either ends appends nothing.

### WebSocket `/socket`

Authenticate the upgrade request in one of two ways:

- Send `Authorization: Bearer <token>`, for clients that can set headers.
- Offer the subprotocols `orrery.v1` and `orrery.bearer.<token>`, for clients that cannot set
  headers, such as `globalThis.WebSocket`. The daemon selects `orrery.v1` and never echoes the
  bearer protocol. Always offer `orrery.v1`, because some clients reject a handshake that
  selects none of the offered protocols.

A refused upgrade never becomes a connection. The daemon responds with the HTTP status and
envelope body from the table above.

After the upgrade, the credential is re-checked before every request on the connection,
before every notification, and every `revalidateMs` (default 5000 ms) while the connection
is idle. If the credential has been revoked or has expired, the daemon closes the socket
with code **4401** (reason `AUTH_INVALID`), stops its subscriptions, and records a
`connection.closed` audit entry. A changed grant takes effect on the next check.

Subscriptions belong to the connection they were created on. A subscription id means
nothing on any other connection: `unsubscribe` reports `stopped: false` there. Reconnecting
requires authenticating from scratch, and a resumed subscription (`since`) is authorized
against the principal's grants at the time of reconnection. Holding an old connection, a
subscription id or a run id grants nothing.

### Dashboard `/dashboard/` (experimental)

Behind the experimental `daemon-dashboard` flag, and only on a listener the `dashboard` option
lists (#2003), a browser signs in once: `POST /dashboard/api/session` with `{ "credential":
"<token>" }` in a JSON body. The daemon checks it with the credential store and answers with a
session cookie, never the token: `__Host-orrery-dash` (`Secure; HttpOnly; SameSite=Strict;
Path=/`) on the tailnet ingress and the local network listener, `orrery-dash` (the same without
`Secure`) on the plain-HTTP loopback listener. The session is 256 random bits kept only as a SHA-256 in memory, bound to
the credential id and the listener; it ends after 12 hours idle, 7 days in all, or at the
credential's expiry, and a restart ends every session. Every request re-reads the credential,
so a revocation or expiry answers `AUTH_INVALID` on the next request and a narrowed grant
applies at once.

- `POST /dashboard/api/rpc` dispatches one request envelope through the same guarded table as
  `/rpc`, but only for the eight dashboard reads `dashboard.session`, `dashboard.overview`
  (#2004), `dashboard.runs`, `dashboard.run`, `dashboard.attention` and `dashboard.agents`
  (#2005, opened to a browser for the screens of #2009), `dashboard.fleet` (#2012, opened to
  a browser for the Fleet screen of #2013), and, only while the `remote-files` flag is on too,
  `dashboard.files` (#2547), with the row reads' `daemon` on a hub, as the
  session's principal, each under
  its own grants (a list holds only the runs the principal can see; a section it lacks the
  permission for reads `forbidden`) and the per-session read limit (`RATE_LIMITED`). They carry
  status and structure; no read returns agent output, the content of a file or a run's inputs.
  `dashboard.files` names a run's files and says how large they are; their content is served at
  [one address of its own](#the-address-of-a-file-2547). That list is written out in `dashboard/methods.ts`, an explicit subset of the
  protocol's `DASHBOARD_METHODS` checked by type and at load; a method added to the protocol does
  not reach a browser without its own reviewed change to that list. Every other
  operation is `AUTH_FORBIDDEN` before its params are read, whatever the credential holds. The
  session and credential are checked again after the body is read and again after the method
  answers: a read still pending at sign-out, revocation or expiry is withheld (`AUTH_INVALID`),
  and one whose grant narrowed while it ran is withheld (`AUTH_FORBIDDEN`) while the session
  lives on.
- `GET /dashboard/api/events` (#2007) is the session's event stream: `text/event-stream`, one
  `dashboard.invalidated` event per invalidation, with the params `dashboard.watch` sends a
  bearer connection and under the same checks, made for the session's principal before anything
  of a change is held for the stream and again before each event is written. A stream names only
  the collections the session can reread through the allowlist above: `session`, `overview`,
  `runs`, `attention`, `agents` and `fleet`. `fleet` is sent only by a hub, and only to a
  session whose scope there is unrestricted, when what it sees of a member moved. The set is derived from that allowlist in code
  and no option widens it. An invalidation is a disclosure of its own, even when it holds only a
  name or an id, so a collection reaches a stream only through the reviewed change that opens
  its read. A run id and a run's event position are written only for a run the session's
  principal can see, under the same per-notification check as on a socket; a burst of more
  changed runs than a watch holds ends the stream with `session`/`overflow`, and the page
  reconnects and rereads. The `session` events that end a stream (a changed grant, a reader that
  stopped reading, an overflow) are kept. It names
  what to reread and carries none of it; the page rereads through `POST /dashboard/api/rpc`. It
  is a route, not a method: it adds nothing to that allowlist, and `subscribe`, `unsubscribe`
  and `dashboard.watch` stay `AUTH_FORBIDDEN` for a session. It passes the same gate as every
  API request (the listener's transport rules, `X-Orrery-Dashboard: 1`, the fetch-metadata and
  `Origin` checks, then the cookie), so a page reads it with `fetch`, not `EventSource`. The
  session and its credential are read again before every event and on the revalidation interval
  (5 seconds): sign-out, expiry or revocation ends the response with nothing more written, and a
  grant that changed gets one `session` event and then the end. A session holds 4 streams; a
  fifth is refused with 429 `WATCH_LIMITED` before anything is written, and the refusal is
  audited. A comment is written every 15 seconds so a dropped connection is noticed, the
  response is sent unbuffered (`Cache-Control: no-store, no-transform`), and a reader more than
  64 KiB behind is ended. Nothing is replayed: a page that connects again rereads.
- `GET /dashboard/api/files/<reference>` (#2547) sends the bytes of one file of a run, only while
  `remote-files` is on: see [the address of a file](#the-address-of-a-file-2547).
- `/rpc` and `/socket` never read the cookie.
- Each listener keeps its transport rules (loopback `Host`, no undeclared proxy, no Funnel, no
  credential in a URL). On the tailnet ingress, where `tailscale serve` sends `Host: localhost`,
  `X-Forwarded-Host` must be the configured tailnet HTTPS name (`ingressOrigin`). On the local
  network listener (#2015) the peer, `Host` and relay rules of
  [its own section](#the-local-network-listener-2015) apply, and its origin is `https://` and that
  `Host`.
- The page's static files (#2008) need no session, but follow the same listener rules: on the
  tailnet ingress the forwarded name must be the configured one, and any `Origin` must be the
  configured `https://` origin, never one derived from the backend `Host` (#2010).
- Every API request needs `X-Orrery-Dashboard: 1`, `Sec-Fetch-Site: same-origin` when sent, and
  an `Origin` equal to the listener's own (required on every non-GET); every non-GET needs a
  JSON content type. The one exception is the address of a file, which a page's `<img>` asks for
  and so cannot carry the header: its own rule is below. No dashboard response carries a CORS header.
- Sign-in allows 5 failures a minute per client address and 30 per daemon, then answers 429
  with `Retry-After`. Every invalid credential gets the same answer. Each attempt takes a slot
  before its body is read and holds it until it succeeds or fails, so attempts in flight count
  against the same limits and concurrent requests cannot all pass the check.
- A sign-in or rpc body must arrive whole within 10 seconds of its route starting to read it
  (#2016). A slower one gets 408 and its connection is closed, so a client that trickles its body
  holds neither a socket nor a sign-in slot past that; the slot counts as a failed sign-in. A
  sign-in body over 4 KiB and an rpc body over 64 KiB get 413, also closed.
- On the loopback listener the dashboard also needs the socket's own peer to be a loopback
  address (#2016). The bind already makes that so; the rule makes the route say it rather than
  assume it, and refuses (`dashboard-peer-not-loopback`) anything else.

#### The address of a file (#2547)

With the incubating `remote-files` flag on beside `daemon-dashboard`, a signed-in browser can see
the files of a run and fetch them. With either flag off there is neither `dashboard.files` nor this
address (404, as any unknown path).

**What this opens, and to whom.** Every credential preset already holds `artifacts.read`, so its
*token* could always read a run's deliverables on `/rpc`. Its *cookie* could not: the session's
fixed list held no read of one. While both flags are on, a session whose credential holds
`artifacts.read` can read the deliverables, and the pictures and audio an agent returned, of the
runs in its scope. That includes a browser the owner let in by approval, whose credential comes from
one of those presets. A session without that grant gets `forbidden`, and the same 403 for every
address. No other artifact read is open to a cookie.

- **The reference.** `dashboard.files` gives each file an opaque reference, which is no secret and
  no proof of anything: it names a kind, a run and an id, and every request for it is authorized
  from nothing. Two kinds are accepted, by an explicit list: a deliverable and agent-returned
  media. A workspace file, or any other kind, is no file here. A reference that is malformed, made
  up, of a kind not listed, or of a run the session may not see gets one 404 with one body.
- **One read path.** The bytes come from the guarded `files.stat` and `files.read` (#2534) as the
  session's principal, so what is redacted, what is withheld and what a file is said to be are
  decided there. A withheld file answers 409 with the fixed sentence.
- **Every piece is asked for again.** A file is read at most 1 MiB at a time, and the next piece is
  read only when the browser has taken the last. Before and after each piece the session and its
  credential are read again and the guard checks the run again, so a sign-out, a revocation, an
  expiry or a lost grant ends a download there by closing the connection. The pieces already sent
  are sent, and a download that stands still is ended only when it asks for its next piece. A file
  that changed is ended the same way, never continued with other bytes. A session has at most 32
  files open; one more gets 429.
- **Another site gets nothing.** The listener's rules and the cookie's `SameSite=Strict` come
  first. Then an `Origin`, when sent, must be the listener's own, and `Sec-Fetch-Site` must be
  `same-origin` or `none` (an address the person opened). A request with no `Sec-Fetch-Site` is
  refused unless it carries `X-Orrery-Dashboard: 1`, so a browser that does not send fetch metadata
  shows no preview. Every answer carries `Cross-Origin-Resource-Policy: same-origin` and no CORS
  header.
- **A file cannot act as the dashboard.** Only checked PNG, JPEG, GIF, WebP and AVIF pictures and a
  short list of audio and video types are sent under their own type. Everything else, HTML, SVG, PDF
  and text included, is `application/octet-stream` with `Content-Disposition: attachment`. All of it
  carries `X-Content-Type-Options: nosniff`, `Cache-Control: private, no-store` and
  `Content-Security-Policy: default-src 'none'; sandbox`, so even a document a browser did show
  would have no origin and run no script. The name in `Content-Disposition` is a run's own text and
  is written so that it cannot end the header or name a path.
- **Ranges** are of the version the first answer named (`ETag` is the hash of what is sent):
  one range gets 206 or 416, several get the whole file.
- **The page's own policy** gains `media-src 'self'` while the flag is on, and nothing else;
  `img-src 'self'` was there.
- **On a hub** a member's files are listed without a reference, and their bytes are not relayed.

`packages/daemon/test/dashboard-files-2547.test.ts` holds this section on every listener, and
`packages/dashboard/test/browser/files.spec.ts` shows in Chromium that an HTML and an SVG file run
no script.

### The coordinator's gateway

The coordinator's host session (#1881, experimental flag `coordinator`) calls no transport. Its
tool calls reach the gateway through a binding to its own thread and session, which can list and
call the gateway's tools and nothing else, carries no credential, and is refused once the session
ends. The gateway calls the guarded method table itself, as the thread's owner: under that
person's current credential, checked again on every call, with its permissions intersected with
the coordinator's reads (`runs.read`, `artifacts.read`, `workflows.read`, `plan.read`,
`agents.read`). It offers only `read` tools of the operator registry whose method and collection
need nothing outside that set. Each such call is checked and audited like any other, with
`transport: "coordinator"`. The operator read model sees the same narrowed grants: its own checks
never read a permission the binding left out, so `discover_orrery` lists only the narrowed
permissions.

A few reads need one more of the person's own grants (#1875), and run narrowed to the reads plus
exactly that grant, for that read alone: `get_configuration_status` and `list_launch_choices`
(`config.read`: configuration ids and status, declared agent, model, role and template ids, never a
command, host or secret), `preflight_launch` and `get_admission` (`runs.start`: side-effect free
validation that answers the launch guards, without the resolved step selections that need
`config.read`; and the person's own admission receipt by id). `get_workflow_draft` (`config.read`) is
offered only beside the draft tools and reads only the draft an approval in the thread covers, still
the person's own and the same draft, or its content is withheld. Each is offered only while the
person's credential holds its grant, asked again when the read completes and at delivery, and made
on this daemon only, never routed to a linked daemon. `get_daemon_resources` is never offered: it
answers the daemon machine's host identity and processor, memory and storage, host telemetry
outside the coordinator's reads.

A tool that changes anything is an action (#1885). It is offered only when its side-effect class
is `ask` in `coordinator.approvals`, its method needs nothing beyond the reads and `runs.start`,
`runs.control`, `inputs.answer` and `plan.write`, and the owner's current credential holds
`coordinator.use` and that method's permission. A call of it is never made on the agent's say-so:
the service journals `action.proposed` with the exact arguments and answers the agent `waiting`.
The owner approves or denies it with `coordinator.actions.decide`. Authority is checked three
times, each against the credential as it stands then, never a copy taken earlier: at the decision
(`coordinator.use` and the method's permission; nothing is recorded for a refused decider); when
the call is made (the approver's credential still in force and still the approver's, still holding
`coordinator.use`, the tool still offered to them under the approvals in force, the approved
arguments still hashing to the digest the call, the proposal and the approval named); and at the
receiving side, because the call goes through the guarded method table as the approver, with every
operation, scope, resource and run-ownership check. A run it starts is the approver's in
`ownership.json`. The coordinator never answers a permission ask: the gateway refuses to propose
or make such an answer, reading the input's kind from this daemon's own record, and
`inputs.answer` refuses any call that carries a coordinator `via` for a `permission` input.
`message_agent` and `set_session_control` (#1887, side-effect class `message`) are such actions:
their method, `operator.controlSession`, needs `runs.control` and `runs.read`, and each waits for
the owner's decision like any other. `get_agent_session` is a read and is offered as one.

A mandate (#1894) is the owner's bounded standing approval, asked for with the coordinator-only
tool `request_mandate`, which is always an ordinary card and is never covered by a mandate. Approved
(possibly narrowed, never widened), the daemon grants it as the approver, recording the credential
they approved with. It names its tools (`start_workflow`, `submit_request`, `cancel_run`,
`resume_run`, `message_agent`, `set_session_control`), the exact workflows and runs they may act on
(and the runs its covered admissions start), a count and an expiry within `coordinator.mandates`. A
later call it covers is decided by it and made at once, without a card, only if every check of an
approved action passes again at the call: the mandate still active, unexpired and with a use left,
the approver's credential still the one the mandate was granted with, still in force and still
holding `coordinator.use` and the method's permission. Anything else is an ordinary card. The call's
records carry `via.mandate` beside the thread and action. A mandate never covers a permission
answer, `respond_to_approval`, `revise_input`, `continue_run`, `publish_workflow_draft` or a call
to a linked daemon; revoking it, `coordinator.stop` and closing the thread end it.

An answer through the coordinator (`respond_to_approval`, `revise_input`, both `ask-always`; #1889)
carries only the person's own choice. At the proposal the gateway reads the input from this
daemon's own record (`inputs.list`, as the owner) and stores it in the action's arguments under
`pending`, beside the agent's exact call: the question, its options or form, its live turn or
revision boundary, the link to its card in Attention (`orrery://gate/<inputId>`), the agent's
answer marked as the coordinator's suggestion, and a fingerprint of the input. `argsDigest` covers
all of it, so the approval binds the answer to that exact input; the journal also records the
digest of the agent's call (`callArgsDigest`), which is the call's own. Refused at the proposal and
again when the call is made, failing closed when the input cannot be read: a `permission` input
(with the link to its card, for the person to answer there); any "always" or remembered answer (an
`always` field, or an option whose id or label reads as one); an input no longer open (`INPUT_CLOSED`,
including a live question whose turn ended: never answered late); an input asked again or changed
since the proposal (`INPUT_CHANGED`: another step attempt, live invocation or revision token, other
options); and a live question held by another daemon instance or whose owner is unavailable
(`INPUT_NOT_OWNED`). An approved answer refused at the call is recorded `failed` with that code,
and the agent is told it was not applied. Made, the answer is the approver's own `human.answered`,
with `via`.

Every action record is appended durably (flushed with its directory) under a key derived from the
action id before anything depends on it: the approval before the call starts, `action.started`
(with the call's idempotency key, `coordinator:<actionId>`, which replaces any retry key the agent
gave) before the call is made, and `action.executed` once it answered. Only the writer that lands
`action.started` fresh makes the call. After a restart a started call with no `action.executed` is
recorded `unknown` under its key and never made again; an approval whose call never started is not
made by itself (the approver's credential is not in the journal) and lapses at its `executeBy`. A
pending action expires after `coordinator.actionExpiryMinutes` (24 hours by default) into
`expired`, never a yes; deadlines are compared as instants with one shared comparator. The
approval's `executeBy` is carried to the dispatch itself: it is asked again after the gateway's
discovery and checks and, synchronously, inside the guarded table immediately before the handler,
so a slow append or discovery never starts an effect late; such a call is recorded `failed`
(`lapsed`) with `attempted: false`. An answer that does not fit the tool's contract is never
reported `ok`: it is recorded `unknown` (`receipt-malformed`) under the call's key and never made
again.

Workflow drafts take one approval per draft (#1891). The draft tools are coordinator-only (the MCP
operator adapter does not publish them) and are the only actions that may need the configuration
grants (`config.read`, `config.write`), and only for the draft methods `workflowDrafts.get`,
`create`, `open`, `apply`, `review`, `dryRun`, `discard` and `publish` (below); deleting and
renaming a workflow are not coordinator tools. `create_workflow_draft` and `open_workflow_draft` are actions
like any other. When one is approved and its call, made as the approver, answers with the
approver's own draft, its receipt names that draft (`workflow-draft:<id>@<createdAt>`), and the
approval covers it in that thread: a later open, edit (`workflowDrafts.apply`), review or dry run
of the same draft is made at once, as the person, through the same execute path with `via` naming
the covering action. The approval is bound at the effect boundary, not on an earlier read: the
call carries a check that the draft service asks synchronously inside the draft's own lock, after
its last await before the write (for review, with the very record the review is made from; for a
dry run, again just before its run is made). It refuses, and nothing is written, unless the turn
the call was made in is still running and the session still bound, no draft action of that
workflow (a discard, or another create or open) has started in the thread since the approval was
read, the approvals in force still offer the call and the person's current credential still holds
`coordinator.use` and the method's permission, and the draft is still the person's and the very
draft the approval made or opened (`createdAt`). So a draft discarded and opened again in the
editor, even while the call waited, or another person's, is not covered, and a covered create or
open never makes a draft. The turn is also checked before the call is made. The execute path
refuses the check on any method but the draft methods, and a draft method that answers without
asking it is answered `INTERNAL`, its result withheld. Edit, review and dry run are refused
without a covering approval; discard always asks, and an executed discard ends the approval. A
covered call that passed its check is journaled with what it came to even if its turn ends
meanwhile (the turn's end waits for it); only its delivery is withheld. The call's `tool.result` names the covering action
(`coveredBy`), and its delivery is checked against the person's authority to act. A stale
revision is answered `CONFIG_STALE`, as in the editor.

Publishing a workflow (`publish_workflow_draft`, #1892) is an `ask-always` action: no draft approval
covers it, and the journal's reducer refuses a mandate's approval of it, as of an answer
(`COORDINATOR_ASK_ALWAYS_TOOLS`). The agent names the draft's revision and the `reviewToken` its
review answered. Before anything is proposed, the gateway reviews the draft again itself, as the
person, through the draft's approval in this thread (a covered `workflowDrafts.review`, which writes
nothing and is bound to the very draft the approval made or opened), and refuses the publish unless
that review is at the same revision with the same token: a draft, workflow file or template that
changed since the agent's review is answered `CONFIG_STALE`, and a thread with no approval of the
person's draft is answered `AUTH_FORBIDDEN`. The action stores that review beside the agent's
arguments under `reviewed` (the published text, exactly the bytes publish writes, the versions, the
draft's `createdAt`, the token, and `writes`: the workflow file's path, each template a starter
brings that publish creates, with its whole text, and the `.layout` sidecar as it is now and as
publish writes it), so the card draws every file publish writes from the daemon's own review and the
person's approval binds all of it by `argsDigest`. The review token binds the same write set,
including the layout file's current bytes. A review that does not say what else publish writes is
never proposed; a draft whose writes would not fit an action's arguments (64 KiB) or bring more new
templates than a card draws (`COORDINATOR_PUBLISH_TEMPLATES_MAX`, 16) is refused (`PUBLISH_IN_APP`)
for the person to publish in the editor, and the app offers no approval on a publish card that does
not draw every argument. The approved call is made as the approver with only the agent's arguments,
and every check is made again: the execute path refuses `workflowDrafts.publish` without an
effect-boundary check, and publish asks it inside its own critical section (the configuration writer
lock and the draft's lock), after its last await and before its first change to the filesystem, with
the draft, the review and the write set publish made there. Everything before it only reads: the
paths are verified inside the configuration directory without making them, the drafts folder is
never made for a publish (the draft's lock alone is taken inside it, and released), and a new
workflow's folder is made only past the check (and removed again, while empty, if publish then
fails). It refuses, and nothing is written and no folder made (`attempted: false`), unless the
approval is still before its `executeBy`, the approvals still offer the call and the approver's
current credential still holds `coordinator.use` and `config.write`, and the draft is still the
approver's, the same draft (`createdAt`, so one discarded and made again to the same bytes is
refused as `DRAFT_REPLACED`), with the same review (`REVIEW_CHANGED`), about to write exactly the
files the card showed (`WRITES_CHANGED`). Publish's own checks (its token comparison and the guard's
configuration authority, asked again under the lock and at activation) still apply. A publish that
answered without asking the check is recorded `unknown`, never `ok`. An executed publish ends the
draft's approval. Its receipt names the workflow, the version published, how activation came out and
the generation then active (`workflow-published:<id>@<version>/<outcome>/<generation>`); a run
admitted before it keeps the generation and version it captured.

A read is checked again when it completes, before its result is used. If the person's credential
was revoked, rotated or expired meanwhile, or no longer allows the method, the result is withheld
and the call answers `denied` (`AUTH_INVALID`). If the turn the call was made in has ended
(cancelled, stopped, closed) or the session it came through was closed, the result is withheld too:
the agent is answered `RUN_STATE`, and the journal records the call as an error (`turn-ended` or
`session-ended`) with no result digest or refs. A turn that ends with calls outstanding records
them that way before `turn.finished`, and their late answers are dropped.

Watches and `notify_user` (#1895) are the gateway's own tools, never in the operator registry and
never over MCP. They are offered while this daemon runs watches (never on `--read-only`), reads are
allowed and the owner's credential holds `coordinator.use` and may read a run. A watch reads the run
as the owner, narrowed, and the owner's credential is asked again, synchronously, before a fire
starts a turn; otherwise the fire is withheld. What reaches the model is the daemon's classification
of the event, never run text. A turn a watch started may only read, notify and turn watches off: a
change in it runs only under a mandate granted earlier, and nothing is proposed (no card, no first
use of a linked daemon, no routed change). A watch on a linked daemon (#1900) names one the thread
has already approved through the owner's own link, never a first use from a watch's turn. It polls
the run's public events on a verified connection of its own, checking the link's binding, the
owner's credential and grant, the link's ownership and the thread's approval before each page is
sent. An unreachable daemon is recorded as such, never as the run finishing; the watch ends after 6
hours unreachable, and at once, without firing, when the link, its owner, its store or the thread's
approval changes or its app relay ends. Every fire is checked again against the owner's credential
and the link's ownership when it is recorded, at wake and synchronously at dispatch. A person cancels a watch with `coordinator.watches.cancel`; the agent has no tool for that.

With `project-memory` on (#1905), `memory_search` and `memory_propose` reach this daemon's memory
service in process, under the owner's current `memory.read` or `memory.write` rather than the
narrowed reads, asked again under the memory journal's lock and before delivery. `memory_propose`
writes only a private, pending proposal that the owner accepts in the memory review (ADR 0014's one
exception to the action gate), and is not offered under `coordinator.approvals.mutate: deny`.
Neither reaches a linked daemon's memory.

Linked daemons (#1898, #1899; incubating: only with the `coordinator-remote` flag on, #1908, and
without it the gateway offers no `daemon` argument and the daemon reads no
`coordinator.linkedDaemons`). A routed call runs there with the `coordinator` preset credential that
daemon issued, under its own guard, and here the owner's own authority still bounds it: a read is
offered only when they could read it here, narrowed, and a change only when they could approve it
here. A link belongs to the principal who enrolled it (`enrolledBy`); any other person's thread is
refused (`LINK_NOT_OWNED`, or `LINK_OWNER_UNVERIFIED` for a record that names nobody) before any
connection opens. The first call a thread makes on a linked daemon is a card naming the daemon and
its store; no mandate covers it. Every routed call opens its own pinned connection and checks the
link, route, enrollment, credential, owner and workspace again before each call it sends, and is
refused if the daemon now names another store. Because the credential is read-only there, no
change is proposed, and answers, revisions, drafts and publishing are never routed. A change whose
call was sent before the connection dropped is recorded `unknown`. A fan-out (`daemon: "all"`, only
`list_runs` and `list_approvals`) answers one group per daemon; an unreachable one carries no rows.

The app relay (#1903) is a linked daemon (`link: "relay"`) usable only by the offering person's
threads, for as long as their connection and credential last. It carries only
`COORDINATOR_RELAY_METHODS`, checked by the coordinator's daemon and again by the app, with a
`coordinator` preset credential the bundled daemon issued (`coordinator.relay.credential`), never
the person's own. Its one change is a routed `start_workflow`: approved in the thread, then asked
again in the app, and made only if the person approves there, by the app with its own credential
under a key derived from the action, stated as `caller-reported`. The relay's allowlist never
carries an answer, and the bundled daemon's `inputs.answer` refuses a `permission` answer carrying a
coordinator `via`. See [COORDINATOR.md](COORDINATOR.md) for the whole feature.

## Deployment

### Loopback (the default)

`127.0.0.1:6722`. Requests must come from a loopback peer, with a `Host` of `localhost`,
`127.x.x.x` or `[::1]`. The `Host` check blocks DNS rebinding. Requests that carry an
`Origin` header are refused unless the origin is listed in `allowedOrigins`. Browsers always
send `Origin`; the CLI and the app's main process do not.

To reach a loopback daemon from another machine, use an SSH tunnel
(`ssh -L 6722:127.0.0.1:6722 host`). Credentials are still required.

### Remote, behind a TLS-terminating reverse proxy

The daemon does not terminate TLS itself. A non-loopback bind is **refused at startup**
unless `trustedProxies` lists the address of the proxy in front of it. Once `trustedProxies`
is set:

- A request from any peer that is not a trusted proxy gets 403. This blocks direct access to
  the backend that would bypass the proxy.
- A request from a trusted proxy must carry `X-Forwarded-Proto: https`. The daemon reads the
  last value, which the nearest proxy wrote. Anything else gets 403.
- `X-Forwarded-For` is used only for the audit log's `remote` field, and only from a trusted
  proxy, taking the right-most entry. Forwarded headers from any other peer are ignored.
  Forwarded headers never identify the caller; only the bearer credential does.
- The proxy must pass through `Authorization` and, for `/socket`, the `Upgrade`,
  `Connection` and `Sec-WebSocket-*` headers. It must not log `Authorization` or
  `Sec-WebSocket-Protocol`.

An example nginx configuration:

```nginx
location / {
  proxy_pass http://10.0.0.20:6722;
  proxy_http_version 1.1;
  proxy_set_header Upgrade $http_upgrade;
  proxy_set_header Connection "upgrade";
  proxy_set_header X-Forwarded-Proto $scheme;
  proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
}
```

Bind the daemon to an interface only the proxy can reach, and list the proxy's address,
for example `trustedProxies: ["10.0.0.10"]`.

### Over ssh, on the owner's own tailnet

With `tailnet-hosts`, a daemon on another machine is reached over the owner's tailnet the same way
as over any network: Orrery's own ssh tunnel to the daemon's loopback listener, with an Orrery
credential. The daemon opens no new listener. What a tailnet adds, and what it is trusted for:

- **Being on the tailnet is not permission.** Every call still needs a credential, and ssh still
  checks the machine against its pinned host keys (`StrictHostKeyChecking=yes`) once it has any.
- **The first host keys can come from the tailnet's coordination server.** A Linux machine running
  Tailscale SSH advertises them. Orrery pins them only when the person chose a tailnet machine, and
  says where they came from. That server is then trusted for the first connection; Tailnet Lock does
  not sign these keys. A machine shared in from another tailnet, or one that advertises none, needs
  its fingerprint from elsewhere. Pins are never replaced from the tailnet.
- **A Windows machine advertises no keys.** Tailscale SSH has no Windows server, so Orrery reaches
  one through Windows' own OpenSSH Server, over the tailnet. The person checks its fingerprint on
  that machine before the keys are pinned, as without a tailnet.
- **A saved machine is a node, not a name.** The address is looked up from the stable node ID at
  each connect. A node that is gone, replaced or offline is refused, never dialled by name instead.
- **The Tailscale client is only read.** Orrery runs it from its fixed install path, never `PATH`,
  with `status --json`; it holds no Tailscale key and changes no setting or policy. What it prints is
  untrusted text, checked field by field.
- **An approval link is offered only if it points to a known login site:**
  `https://login.tailscale.com`, or the https origin in `ORRERY_TAILNET_LOGIN_ORIGIN`. The link is read
  from what ssh prints, which any ssh server can write, so this limits where it leads and does not
  prove who sent it.

### Tailnet ingress, behind `tailscale serve` (Linux)

A client that cannot use SSH can reach a daemon over the owner's own tailnet through a
**second, opt-in listener** on a Unix socket (#1644; design in
[archive/research/tailnet-https-ingress.md](archive/research/tailnet-https-ingress.md)). The loopback
listener above is unchanged. `tailscale serve` terminates TLS on the host and proxies to the
socket: `tailscale serve --bg --https=443 [--accept-app-caps <name>] unix:<socket>`.

`startDaemon({ tailnetIngress: { socketPath, appCapability? } })` opens it. It refuses to start
unless:

- the daemon uses token authentication (never `loopback-unauthenticated`), and the host is Linux;
- the socket's directory already exists, is a real directory (not a symlink) owned by the
  daemon's user with mode `0700`, and every directory above it is owned by that user or root
  and not writable by others (a root-owned sticky directory such as `/tmp` is allowed);
- the socket path is free, or holds a socket of the daemon's user that no longer accepts
  connections (left by a killed daemon), which is removed. A file, a symlink, a live socket
  or another user's socket is never replaced.

The socket is created with mode `0600`. Requests on it pass these rules instead of the
trusted-proxy and loopback `Host` rules (serve sends `Host: localhost` to a Unix backend):

| Rule | Refused as (audit reason) |
| --- | --- |
| `X-Forwarded-Proto` must be `https`. Serve sets it only over TLS and strips client copies. | 403 `ingress-not-https` |
| A `Tailscale-Funnel-Request` header (public internet through Funnel) is refused. | 403 `ingress-funnel` |
| With `appCapability` set, `Tailscale-App-Capabilities` must be a JSON object holding that capability. Serve writes it only with `--accept-app-caps`, from the tailnet policy, and strips client copies. | 403 `ingress-app-capability` |
| `Origin`, no credential in the URL, and a valid bearer credential, as on every listener. | as above |

`X-Forwarded-For` (the tailnet peer's address, set by serve) is the audit record's `remote`.
Tailscale identity is never an Orrery principal: the credential is the only identity, and the app
capability only narrows which tailnet devices may try.

Only root (tailscaled) and the daemon's own user can connect to the socket. A process running
as the daemon's user can also forge serve's headers on it; it can already read
`local-client.token`, so this adds no exposure.

From a shell: `orrery serve --tailnet-ingress <socket> [--tailnet-app-capability <domain/name>]`
(with the experimental `tailnet-https` feature). It refuses to start unless token authentication is
on and the running `tailscaled` (the process that terminates HTTPS) is a vetted release build,
with the CLI on the same release. Both are read with `tailscale version --daemon --json` from the
CLI's fixed install path; a daemon that does not answer, a development or unrecognized build, or
a CLI and daemon on different releases refuse. Once listening it prints the one root command that points serve at
the socket, `sudo /usr/bin/tailscale serve --bg --https=443 [--accept-app-caps=<name>]
unix:<socket>`, and warns when the tailnet lists no HTTPS certificate domain yet. Orrery never
runs serve itself and never edits tailnet policy.

The daemon itself does not check the Tailscale release; `orrery serve` does. Serve's Unix-socket backends and app-capability forwarding had security
fixes in 2026 (TS-2026-005, TS-2026-016, TS-2026-017), so the minimum is Tailscale 1.104.4, and
the CLI leaves the ingress disabled outside the vetted range (#1645). Windows hosts cannot use
this route: serve does not proxy to Unix sockets there.

### Proxy socket, behind a TLS sidecar (containers, Linux)

A daemon in a container (#1863) has no `tailscaled` of its own and no SSH server, and publishing
its TCP port would make it see Docker's bridge, not loopback. It is reached through the same
second listener as the tailnet ingress, under the name **proxy socket**: a Unix socket in a
directory that a TLS-terminating sidecar container shares as a volume. The sidecar is
`tailscale serve` in a Tailscale container, or Caddy with your own certificate. The daemon
container publishes no port.

`startDaemon({ proxySocket: { socketPath } })` opens it. From a shell:
`orrery serve --proxy-socket <socket>`, with the incubating `docker-images` feature
(`ORRERY_INCUBATING=docker-images`). It differs from the tailnet ingress only in these ways:

- `orrery serve` does not read a local Tailscale release (#1645): there is none in the daemon's
  container. Pin the sidecar's image in whatever runs it.
- There is no app capability gate. A proxy other than `tailscale serve` passes a client's own
  `Tailscale-App-Capabilities` header through, so the daemon never reads it on this listener.
- It cannot be combined with `--tailnet-ingress`: they are one listener.

Everything else is the tailnet ingress's, above:

- token authentication only, and Linux only;
- the socket's directory must already exist, owned by the daemon's user with mode `0700`, with
  no ancestor that another user could swap; a leftover socket is replaced only when it is a dead
  socket of the daemon's user;
- the socket is created with mode `0600`, so only root and the daemon's user can connect;
- `X-Forwarded-Proto` must be `https` (403 `ingress-not-https`), a `Tailscale-Funnel-Request`
  header is refused (403 `ingress-funnel`), the `Origin` and no-credential-in-URL rules apply,
  and the bearer credential is the only identity;
- `X-Forwarded-For` is the audit record's `remote`; the loopback `Host` rule does not apply,
  because the sidecar forwards the client's `Host`.

#### What the socket cannot prove: the sidecar's deployment requirements

The daemon sees only what the sidecar forwards. Its checks on this socket establish that a
caller reached the socket's directory and presented a valid bearer credential; they do not
establish that the caller came from a private network. Refusing a request that carries
Tailscale's Funnel marker says nothing about a public proxy that never sets it: a Caddy sidecar
published on the internet passes every check above. The proxy socket's tests show the daemon's
rules, not these properties. So whoever deploys the sidecar must make it:

- **enforce private ingress itself.** Serve the daemon only on the network you mean (a tailnet
  name with Funnel off, or a Caddy listener bound to a private address or behind a firewall).
  Caddy's route can be internet-facing; nothing in the daemon stops that. Where the sidecar can
  mark a request as public, as `tailscale serve` does with `Tailscale-Funnel-Request`, keep that
  marker so the daemon can refuse it;
- **set the forwarded scheme itself:** write `X-Forwarded-Proto: https` for the TLS it
  terminated, and never pass a client's copy through;
- **set the audit address itself:** the daemon records the last `X-Forwarded-For` entry, so that
  entry must be the peer address the sidecar accepted the connection from. A sidecar that passes
  a client's header through unchanged lets the client choose the audit record's `remote`;
- **run as root or as the daemon's user**, the only users the `0600` socket admits, and share
  the socket's directory with that container only.

Caddy's `reverse_proxy` sets `X-Forwarded-Proto` and `X-Forwarded-For` from the connection by
default and does not trust a client's copies unless `trusted_proxies` says otherwise;
`tailscale serve` sets both and marks Funnel requests. Keep those defaults. Whatever the sidecar, bearer
credentials stay mandatory and the only identity: nothing the sidecar forwards (a scheme, an
address, a Tailscale header) admits a request without one.

Pair the client with a credential the container issues,
`docker exec <container> orrery auth issue <name> --preset client --expires-at <time>`,
imported into a saved HTTPS connection
([daemon connection](daemon-connection.md#saved-https-connections-1646)).
## Dashboard (experimental)

The daemon dashboard is a read-only web page served by the daemon itself, behind the experimental
`daemon-dashboard` flag (docs/adr/0015-daemon-dashboard.md; promoted from incubating in #2020).
The owner opts in with `experimental: { daemon-dashboard: true }` in `orrery.config.yaml` or
`ORRERY_EXPERIMENTAL=daemon-dashboard`; the flag's warning is shown in the app's Settings review
before a change that turns it on is saved, and logged by the daemon whenever it runs with the flag
on. Nothing serves the page unless the owner also asks: `orrery serve --dashboard` (#2010).

**Turning it on.** `orrery serve --dashboard`, with the flag on. It is refused, and the daemon
does not start, when:

- the flag is off (the message names the opt-in);
- the daemon runs with `--unauthenticated-loopback`, because a browser signs in with a credential;
- the main listener is not loopback-only: bound off loopback or behind a `--trusted-proxy`. The
  daemon applies the same rule again where it resolves the mount. The local network listener is
  a separate opt-in with its own rules: `--dashboard-lan`, below.
- `--tailnet-ingress` is open but the tailnet lists no HTTPS certificate domain in
  `tailscale status --json` (`CertDomains`), so no browser origin could be checked.

**What becomes reachable.** With `--dashboard`, under `/dashboard/` only:

- on the loopback listener (`http://127.0.0.1:<port>/dashboard/`), to processes on this machine;
- with `--tailnet-ingress`, at `https://<CertDomains[0]>/dashboard/`, to the tailnet devices your
  tailnet policy lets reach port 443 on this machine (and that carry the app capability, when the
  daemon was started with `--tailnet-app-capability`).

That is the page's static files, sign-in and sign-out (`/dashboard/api/session`), the event
stream (`/dashboard/api/events`) and the six reads `dashboard.session`, `dashboard.overview`,
`dashboard.runs`, `dashboard.run`, `dashboard.attention` and `dashboard.agents`
(`/dashboard/api/rpc`), and with the `remote-files` flag on too a run's files
(`dashboard.files` and `/dashboard/api/files/`, #2547). Nothing in it writes.
`orrery serve` prints each address at start. Every rule in
[the transport section](#dashboard-dashboard-experimental) applies; the expected origin on the
ingress is `https://` and the first `CertDomains` name, which `X-Forwarded-Host` and `Origin` must
match. Funnel requests are refused whatever serve's configuration says; when
`tailscale serve status --json` shows Funnel on for that name's port 443, `orrery serve` also
warns at start.

**A credential for it.** Sign in with the least credential that does the job: a `viewer`
credential (`orrery auth issue <name> --preset viewer`) signs in and sees every workflow and run,
with "no access" on the host panel. For the host panel, `orrery auth issue <name> --preset
dashboard` (also behind the flag) issues the viewer's grants plus `host.telemetry.read`, over
every workflow and run. The record names only permissions earlier releases know, so they read it;
`orrery auth list`, `rotate` and `revoke` treat it as any other credential. `orrery serve
--dashboard` prints the `viewer` command first and names `dashboard` as the host-panel option.

**Cookie and token are not the same scope.** The session cookie a browser receives at sign-in is
accepted only on the dashboard routes, and only for the dashboard allowlist (`dashboard.session`,
`dashboard.overview`, `dashboard.runs`, `dashboard.run`, `dashboard.attention`, `dashboard.agents`,
and a run's files while `remote-files` is on). The token typed in to get it is not narrowed by the
dashboard: it is an ordinary bearer credential, accepted on every daemon API with its full grants. A
token from `--preset dashboard` reads every workflow and run plus host telemetry through any read
method a client could call, not only through the page. Treat it as any other daemon credential: set
`--expires-at`, keep it off shared devices, and revoke it when the device is done with it.

**A hub's credential on a member (#2011).** A daemon that will read another daemon for its
dashboard (the hub reading a member, #2012) holds a credential there that is separate from the
one delegation uses. Enrollment has a *purpose*:

| Purpose | Enrolled with | Credential the remote issues | Files beside the config (`auth/remotes/`) |
| --- | --- | --- | --- |
| `delegation` (the default) | `orrery remote enroll <id>` | `client` preset, scoped to the delegated workflows and the parent's own runs; until revoked | `<id>.json`, `<id>.<credential id>.token`, `<id>.json.pending-revoke` |
| `dashboard` | `orrery remote enroll <id> --dashboard` | `dashboard` preset: reads only, every workflow and run; expires (90 days, or `--expires-at`) | `<id>.dashboard.json`, `<id>.dashboard.<credential id>.token`, `<id>.dashboard.json.pending-revoke` |

**A delegation credential changes only when you enroll.** Nothing renews it, so one issued before its
remote had `files.read` stays without it. Enrollment names the `client` preset and no permission
besides, and the remote decides what that preset holds. If the incubating `remote-files` flag is on for
the `orrery` command in an SSH session on the remote, a credential enrolled or rotated from then on holds
`files.read`, for the runs that the parent started there (#2540).

What the purposes share is what says which machine the remote is: the host-key pins
(`<id>.known_hosts`, and `.jump`) and one enrollment lock per remote. Every purpose verifies the
hops the same way, against a pin already on file or a fingerprint you give, and refuses before
ssh starts otherwise. Everything else is per purpose, so:

- **Either is revoked without the other.** `orrery auth revoke <credential id>` on the member
  ends that one credential. Revoking the dashboard credential leaves delegation to the member
  working; revoking the delegation credential leaves the hub reading. Re-enrolling or rotating
  one never reads or writes the other's record, credential file or journal.
- **The hub's credential cannot change anything on a member.** It is issued by the member's own
  CLI from the `dashboard` preset (`runs.read`, `artifacts.read`, `workflows.read`, `plan.read`,
  `agents.read`, `host.telemetry.read`), over the same pinned ssh. Enrollment keeps it only if
  the record the member printed holds nothing but those permissions, no grant outside
  `permissions` (secrets, capabilities, disclosures, plan or memory grants) and an expiry, and if
  the member's daemon then lists no method for it that this release knows as a mutation, a
  decision or a configuration method. Anything else is refused, revoked on the member and not
  saved. The purpose takes no credential a person saved or pasted, so the hub cannot be handed a
  broader one. A member's daemon enforces the grant on every call, as for any credential: used
  directly against the member, it is refused every mutation, decision and configuration method
  in the matrix above. Like any `dashboard` token it is still an ordinary bearer credential for
  the member's read methods, so it is stored readable only by the daemon's user and expires.
- **Checked before it is sent.** A reader on the hub never holds the credential. It gets an
  enrolled link (`enrolledLink` in `packages/daemon/src/delegation/links.ts`): a remote that is
  not enrolled for the purpose, whose record is unreadable or another remote's or another
  purpose's, whose configured route is not the enrolled one, whose credential file is not the
  enrolled credential, or whose credential has expired, is refused with nothing connected to and
  nothing sent. ssh then goes only to the pinned hosts and only while they present the enrolled
  keys. The credential is sent only by `withLinkedDaemon`, which makes two checks on every
  connection, in order.
- **The workspace is confirmed before the credential is sent.** The pinned host key says which
  machine answered, not which workspace the daemon on its port serves. So the first request on
  a connection carries no credential. It is the workspace proof: `POST /link/proof` with the
  credential's public id and a fresh nonce in two headers, and no body. The member answers an
  HMAC-SHA256 over the id, the nonce and its own workspace id, keyed with the SHA-256 of the
  credential's secret half. That hash is all a daemon keeps of a credential, and the hub
  computes it from the token. The hub compares the answer with the value for the workspace it
  enrolled, and sends the credential on that same connection only when they match. A daemon
  that serves another workspace, one that does not hold the credential's record (another store
  behind the same host key and port), and one that cannot answer (an Orrery from before the
  proof, or without the flag) are refused there: the credential was not sent, and reads of that
  member stay unavailable until it proves or is enrolled again. Re-enrolling makes the same
  check before it sends the credential on file again.

  What the proof gives an uncredentialed caller is nothing it can read. The answer never names
  the workspace; an id the member does not hold is answered in the same response shape under a
  key drawn at start-up, so the shape does not say whether a credential exists (the shape
  matches; no claim is made about timing); and the value is no credential, because `/rpc` still
  takes only the token. The request must come from a loopback peer: the socket's own address,
  whatever the listener is bound to, and not a trusted proxy. The hub's ssh forward to the
  member's loopback port is such a peer. Proofs are bounded to 60 a minute across every asker,
  reserved before the credentials file is read; past that the answer is 429 with `Retry-After`,
  and the hub refuses the member for that connection as it does any unanswered proof. A request
  refused by either rule reads no credential store. It then passes the listener's rules
  (loopback `Host`, no undeclared proxy, no credential in the URL), is refused when it carries an
  `Origin`, and is answered only on the TCP listener, in token mode, with the flag on. A revoked or
  expired credential is still proven, because the member holding its record is the workspace
  that issued it; the credential is then refused as any revoked one is.

  The limits. The proof says the daemon that answered holds the enrolled credential's record
  and serves the enrolled workspace. It does not show that nothing on the member's own machine
  sits between ssh and that daemon: a process there that took the daemon's port and forwards
  to the daemon passes the proof along with everything else, as it would for any local client
  of that port. The ssh pin is what says the machine is the enrolled one. A person who can read
  the member's credentials file and answer on its port could also answer the proof; that
  person could not call the daemon with the file, and before the proof needed nothing at all
  to be sent the credential. The first enrollment has no workspace to compare, so the
  credential it has the member issue is proven by using it once, as delegation's is, and is
  revoked on the member if the daemon does not accept it. Delegation's own sessions do not ask
  for the proof yet: they check the workspace on the first credentialed answer, as before.
- **The read scope is checked on every connection.** The first credentialed exchange
  (`verifyLinkedDaemon`) must name the enrolled workspace and principal, and then passes the
  same authority check enrollment made: the member's daemon must grant the credential nothing
  but the `dashboard` preset's reads, and list no method for it that this release knows as a
  mutation, a decision or a configuration method. A credential the member widened after
  enrollment is refused on the next connection, before anything is read with it. A daemon that
  fails either part is asked nothing else.
- **Renewal.** Enrolling again within 30 days of the expiry issues a new credential and revokes
  the old one on the member; before that it reuses the one on file. `--issue` replaces it at
  once. A credential that could not be revoked stays in that purpose's journal, with a warning,
  until the next enrollment of that purpose settles it.
- **Refusals.** Without the flag on the hub, `--dashboard` and `remotes.enroll` with
  `purpose: dashboard` are refused by name before anything is read. A member whose Orrery has no
  `dashboard` preset, or whose CLI runs without the flag, refuses to issue: enrollment then fails
  saying which, and saves nothing (no record, credential, journal entry or pin). On Windows,
  which cannot order the files across a power loss, a hub cannot enroll for the dashboard yet.
- **Rolling back.** The delegation files are written exactly as before purposes, and a release
  from before them never opens the `dashboard` files, so it still delegates.

- **What the hub reads with it (#2012).** A daemon whose configuration lists `dashboard.members`
  reads each member with that credential, only through `enrolledLink` and `withLinkedDaemon`, so
  every read makes the checks above on its own connection. On its own schedule it asks the member
  one method by fixed name, `dashboard.overview`. A caller's row read that names the member
  (`daemon`, 2.97) makes one more read, again by fixed name from a table of five
  (`dashboard.runs`, `dashboard.run`, `dashboard.attention`, `dashboard.agents` and, from a member
  with `remote-files` on, `dashboard.files`, whose rows lose their address here) with only the
  params the hub parsed: a method name a caller sends is never passed on, and the strict params
  refuse anything else before a member is reached. A browser session names a member under the same
  clamps as a bearer caller (#2013). What it keeps is the last
  overview, in memory, bound to the workspace and credential the link verified, without the
  member's `context`. A refused credential, a widened one, a different workspace or principal,
  and a member without the dashboard drop it at once; a member that stops answering keeps it,
  marked with when it was last heard. A failure is kept only as a fixed word: never the error's
  text, a host name, an address or a credential id. `dashboard.fleet` shows members only to a
  caller whose scope on the hub is unrestricted, and each part of a member's overview only under
  the grant that part needs on the hub, because the member credential sees all of the member.
  Reads are bounded: four members at once, a 5 second deadline per call, every 5 seconds while
  a `dashboard.watch` that can hear the fleet is open and every 60 otherwise, backing off from 2
  to 60 seconds after a failure. A relayed read applies the same clamps as the fleet (restricted
  scope sees no member; each part under its grant on the hub; hosts only with `agents.read`), and
  its revision is over what that caller sees. A `fleet` invalidation reaches a watcher only when
  what it sees of the member moved, compared under the grants its watch was opened with, so a
  change confined to a part it may not read sends it nothing, and a restricted watcher, a
  browser session's stream included, is never sent one.

A further purpose is one more entry in the same table (`PURPOSES` in
`packages/daemon/src/delegation/purposes.ts`). `coordinator` is one (#1897, #1898): the read-only
credential a linked daemon issues another workspace's coordinator (see the `coordinator` preset).

**Where it is.** `orrery dashboard status` says whether a daemon in this workspace serves the
dashboard, each listener and its address (with the local network listener's certificate
fingerprint), and the daemon's role. It asks the daemon with
`dashboard.status` (2.98, #2017) under the local client credential, which also gives the open
session count and a hub's members, and falls back to `dashboard.session` for the role on a daemon
without it. It prints no credential. `serve` records this in `auth/dashboard.json` (no secret in
it) and removes it when it stops.

**Who is signed in (#2017).** `orrery dashboard sessions` lists the open browser sessions over
`dashboard.sessions.list` (`config.read`): each session's public id, the credential and principal
it was made from, the listener, the client address it signed in from, when it was made and last
used, and when it ends. `orrery dashboard sessions revoke <id>` ends one session over
`dashboard.sessions.revoke` (`config.write`) without revoking its credential; revoke the
credential (`orrery auth revoke`) to end every session made from it and stop new sign-ins. The
public id is 96 random bits drawn at sign-in apart from the cookie, so a list, a log line or an
audit record that names it cannot be replayed as a session. A browser session cannot call
either method, whatever its credential holds: neither is in the dashboard's allowlist. Sessions
are still memory only, and a restart still ends them all.

**Approve-in-app sign-in (#2018).** A browser can ask to be signed in instead of pasting a
credential. `POST /dashboard/api/signin` (the dashboard's `Host`, `Origin`, custom header and
JSON content-type checks, like every data route) first takes a slot in its own limiter, 3 a
minute per client address and 12 per daemon, before anything else is read; the body is never
read. It makes a waiting request, at most 5 per daemon, living 5 minutes, and answers an
8-character code (31 characters with no `0`, `O`, `1`, `I` or `L`, about 2^39.6 codes) with a
pre-session cookie: 256 random bits, `HttpOnly`, `SameSite=Strict`, `__Host-` and `Secure` on an
https listener, of which the daemon keeps only the SHA-256. The owner lists waiting requests with
`orrery dashboard pending` and approves one with `orrery dashboard approve <code>` (or denies it).
The approval issues a read-only credential for that browser and discards its token; the page's
`POST /dashboard/api/signin/wait`, carrying the pre-session cookie and nothing else the daemon
reads, then makes a session from that credential exactly as a pasted credential's (same table,
same rechecks, same revocation), once. Before approval the wait route answers `waiting` and the
request's end and nothing more; a request denied, voided after three wrong codes, expired,
claimed or unknown gets the refusal every failed sign-in gets, and its cookie is cleared. A code
alone claims nothing: another browser that learned it has no cookie for the request. An approval
no browser claims within the request's 5 minutes has its credential revoked. None of this exists
on `--read-only` or with the flag off. Audit: `signin.requested` and `signin.ended` (listener and
client address; never the code), the owner's `operation` record naming the issued credential id,
and `session.opened` with reason `approved`.

**Live qualification.** The automated tests drive the tailnet route with a synthetic listener
harness that speaks as `tailscale serve` over the Unix socket, not a live tailnet, and the local
network listener with a synthetic interface and simulated peers, not a real network. Live
qualification of both was a hard promotion gate (#2020): each was run once on test machines
before the flag was promoted, and the results are on the checklist below.
Orrery never runs
`tailscale serve` or edits tailnet policy.

### The local network listener (#2015)

For people and devices on the local network that are not on a tailnet. The main listener's rule
does not change: it still refuses a non-loopback bind without `--trusted-proxy`, and
`validateDeployment` is the same. The local network gets a door of its own, narrower than the
main one:

```sh
orrery serve --dashboard --dashboard-lan 192.168.1.20:6723 \
  [--dashboard-name orrery.lan] [--dashboard-tls-cert cert.pem --dashboard-tls-key key.pem] \
  [--dashboard-allow 192.168.2.0/24]
```

- **Opt-in at start-up, per machine.** A start-up flag, never workspace configuration, so
  `config.set` from another machine cannot open it. It needs `--dashboard` and token
  authentication; `--dashboard-name`, `--dashboard-allow` and the certificate flags are refused
  without `--dashboard-lan`. The desktop app's bundled daemon never passes it: that daemon stays
  on loopback.
- **Dashboard routes only.** It is a separate TLS listener with its own gate. It answers the page,
  sign-in and sign-out, the event stream and the six reads under `/dashboard/`, with `remote-files`
  on also [a run's files](#the-address-of-a-file-2547), and 404 for everything else: `/rpc`,
  `/socket` (no upgrade is answered), `/health` and the workspace proof `/link/proof`. A bearer
  credential is never accepted there.
- **One private address of this machine.** The bind address must be held by an interface of
  this machine and lie in `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`,
  `fc00::/7` or `fe80::/10` (a link-local IPv6 address with its zone, `[fe80::…%en0]:6723`). The
  start is refused with `DaemonSecurityError`, before any port opens, for `0.0.0.0`, `::`, a
  public address, loopback, an address no interface holds, and tailnet addresses
  (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`), whose route is `--tailnet-ingress`.
- **Peers.** The socket's own peer address, never a header, must be inside the bound interface's
  subnet (from its netmask) or a range given with `--dashboard-allow` (repeatable). Both kinds of
  range obey one rule: wholly inside one of the private ranges above, sharing no address with a
  tailnet range (so `fd00::/8`, which holds `fd7a:115c:a1e0::/48`, is refused). When the OS
  reports an interface subnet that breaks it (a `/0`, a `/8` on a `172.16/12` or `192.168/16`
  address), the start is refused before any port opens; nothing is clamped. Anything else is 403
  with an `authn.denied` record (`lan-peer-not-allowed`).
- **Nothing relayed.** A request carrying `X-Forwarded-*`, `Forwarded`, `Via`, `X-Real-IP`,
  `CF-Connecting-IP`, `True-Client-IP`, `X-Client-IP` or any `Tailscale-*` header (Funnel's
  included) is 403 and audited (`lan-relayed`), so a port-forward through a proxy, or a public
  proxy in front, fails closed.
- **Host.** The bound address or a `--dashboard-name`, with the listener's port (or without it
  on 443). Anything else is 403 and audited (`lan-host`): this is what stops DNS rebinding. The
  page's `Origin` must then be `https://` and that same host.
- **TLS always**, 1.2 or later; plain HTTP to the port gets no dashboard answer. With
  `--dashboard-tls-cert` and `--dashboard-tls-key` (both or neither) the owner's own certificate
  is served, and a certificate and key that do not match refuse the start. Otherwise the daemon
  makes one: P-256, self-signed, the address and the names as subject alternative names,
  `auth/dashboard-lan.key.pem` and `auth/dashboard-lan.cert.pem`. It is reused across restarts
  while it names the same address and names and has more than 30 days left (it lasts 397);
  otherwise a new one is made and the fingerprint changes. The key's privacy is established, not
  assumed. On Linux and macOS the auth directory must be a real directory of this user's with no
  group or other bits, and the key is created owner-only at creation (`O_CREAT|O_EXCL|O_NOFOLLOW`,
  mode 0600, checked through its handle, flushed, renamed into place). A key on file is opened
  without following links and reused only when it is a regular file with one link, owned by this
  user, with no group or other bits; the certificate beside it must be this user's and writable by
  no one else. Anything else refuses the start with `DaemonSecurityError` naming the file, and
  changes nothing: remove it to have a new one made. On Windows, mode bits are not an ACL, so
  Node's file steps are not used (#2330): the key and certificate are kept in
  `auth\dashboard-lan` through the packaged first-run native layer, as the judge's budget is. That
  layer creates the directory with a protected DACL naming only this user and SYSTEM (it never
  adopts an existing one), checks it, its ownership and its whole ancestry on every start, reads
  each file only when it is a single-link regular file with such an ACL, and writes the two fixed
  names through a flushed temporary file renamed by handle. The daemon loads the addon before any
  of these steps, so a refusal always comes from that verifier: a directory or file there that it
  refuses stops the start, changing nothing, and the error names its finding. Where the addon does
  not load (a source checkout without it built), the daemon neither reads nor changes anything in
  `auth\dashboard-lan`, a pair a packaged run left there included. There, or where the layer
  cannot make a new directory (the workspace sits under a folder others can change), no key is
  kept: each start makes one in memory only, `orrery serve` says so, and the
  fingerprint changes on every restart. Name your own certificate to keep one there. The
  `windows-dashboard-lan-key.yml` workflow runs this on NTFS as a standard user.
  `orrery serve` and `orrery dashboard status` print its SHA-256 fingerprint: compare it with the
  one the browser shows before accepting the certificate warning.
- **The browser session** is as on the other listeners, with the `__Host-orrery-dash` cookie
  (`Secure; HttpOnly; SameSite=Strict; Path=/`), bound to this listener: a session made on
  loopback or the ingress is no session here. No `Strict-Transport-Security` is sent, so the
  daemon does not pin a browser to https for the address or name.
- **Any operating system.** It is plain Node TLS, so a Windows or macOS standing daemon can use
  it. The address and interface rules are unit-tested against what Linux, macOS and Windows
  report; the listener itself has run natively on Linux only.

What the daemon **cannot** detect: a person who tunnels the port out by hand (an SSH reverse
forward, a VPN or a tunnelling agent on the same machine or subnet) so that the outside reaches
it through a peer address that looks local, or a router that rewrites source addresses. Those
requests carry no relay header the daemon can see. Authentication is still required in every
case: a peer that passes every network rule gets only the sign-in page until it presents a
credential. Firewall rules and discovery (mDNS) are not Orrery's; nothing opens a port in the
firewall.

### Dashboard threat model (#2016)

What the dashboard defends against, how, and the test that fails if the defence is removed. Every
test named here is in `packages/daemon/test/dashboard-security-2016.test.ts` unless another file
is given; that suite walks each case on every listener that carries the dashboard (loopback,
the tailnet ingress through a synthetic `tailscale serve` harness, and the local network
listener with simulated peers) and every route under `/dashboard/`. The origin, host, clamp,
revocation, peer, body deadline, sign-in limiter, Funnel, URL credential, custom header, content
type, static path and policy header cases were mutation-checked: removing the check in the source
makes its named test fail. So were the approve-in-app sign-in routes' (#2018) guard, pre-session
cookie, listener binding and asking limiter.

| Threat | Mitigation | Tested by |
| --- | --- | --- |
| The page is reachable from the internet | No public bind; Funnel refused; the local network listener binds one private address and admits only peers in its ranges; forwarding headers refused off a declared proxy; loopback requires a loopback peer; sign-in needed regardless | "refuses forwarding and relay headers from a peer nobody declared, and Funnel everywhere"; "refuses a non-loopback peer on the loopback listener"; "refuses a public, tailnet or out-of-subnet peer on the local network listener"; bind refusals in `dashboard-lan-2015.test.ts` |
| Someone on the same network without a credential | Every data route needs a session; the cookie is 256 random bits kept only as a hash; forged, malformed, doubled and other listeners' cookies are no session; 5 failed sign-ins a minute per address and 30 per daemon, reserved before the body is read | "refuses every data route with no cookie"; "never turns a forged, malformed or doubled cookie into a session"; "refuses a cookie made on another listener on every one"; the two sign-in flood tests |
| `POST /dashboard/api/signin` (#2018): a page or a peer asks the owner to approve a browser, or floods the table of waiting requests | The listener's gate, then the same guard as every API route (`Host`, exact `Origin`, fetch metadata, `X-Orrery-Dashboard: 1`, JSON content type); 3 requests a minute per address and 12 per daemon, reserved before the table is touched, and at most 5 waiting; the body is never read, so a slow one holds nothing; the answer is a code and a pre-session cookie (`HttpOnly`, `SameSite=Strict`, `__Host-` and `Secure` off loopback) named apart from the session cookie; no session is made, and only the owner typing the code approves | "refuses a cross-site, Origin-less or rebound request to ask or to wait on every listener, and starts or answers nothing"; "answers a request to ask without reading its body, limits asking per address before the table, and holds five"; every sweep over the suite's route list (Origin, fetch metadata, content type, `Host`, relay headers, peers, URL credentials, preflight, policy headers); limits and flow in `dashboard-signin-2018.test.ts` |
| `POST /dashboard/api/signin/wait` (#2018): a pre-session cookie used as a session, a code or a forged cookie used to claim an approval, a cookie carried to another listener, or a wait used to learn a request's state | The same guard; only the pre-session cookie names the request (a code in the body is not read), and it is bound to the listener that issued it; a missing, forged, malformed, doubled or renamed cookie gets the one refusal every failed sign-in gets; before approval the answer is `waiting` and its end, nothing more; the session is made once, for the browser holding the cookie, from the credential re-read; the session cookie is read under its own name only, so dashboard reads, the event stream, `/rpc` and `/socket` take no pre-session cookie | "takes a pre-session cookie for no session: no dashboard read, no event stream, no /rpc or /socket"; "answers a wait with no cookie, or a forged, doubled or renamed one, as it answers none, and learns nothing"; "honours a pre-session cookie only on the listener that issued it, before and after approval"; the cross-site case and sweeps above; "signs in exactly the browser that asked …", the denial, voiding and expiry tests in `dashboard-signin-2018.test.ts` |
| A web page in the person's browser calls the dashboard (CSRF) | `SameSite=Strict`; exact `Origin` (required on every write; `Referer` never stands in); `Sec-Fetch-Site: same-origin` when sent; `X-Orrery-Dashboard: 1`; JSON content type; no CORS and no preflight answer | the five tests under "cross-site requests" |
| DNS rebinding | `Host` must be a loopback name on loopback, the configured tailnet name (`X-Forwarded-Host`) on the ingress, the address or a configured name on the local network listener; checked even when the rebound page's `Origin` agrees with its `Host` | "refuses a Host the listener does not answer to, on every route" |
| A credential where it can leak | Never in a URL on any route; never echoed in a body, a header, an audit record or a log line, and neither is a cookie or the hash of either | "refuses a credential in the query on every route of every listener"; "never echoes a token, a secret, a cookie or its hash …" |
| Cookie theft or a credential that should no longer work | `HttpOnly`, `Secure` off loopback, idle and absolute limits; every request re-reads the credential: revocation, expiry and a narrowed grant apply on the next request and end open streams; the owner can revoke one session (#2017) | "refuses the next request of every session once its credential is revoked"; "ends a session, and its open event stream, when its credential is revoked mid-stream"; "ends a session at its credential's expiry"; "ends a stream with one session event when the credential's scope is narrowed mid-stream"; `dashboard-lifecycle-2006.test.ts` (a read pending at revocation is withheld); `dashboard-session-management-2017.test.ts` |
| A signed-in browser escalates to a write | The cookie route dispatches only the eight `DASHBOARD_METHODS` reads, whatever the credential holds; `/rpc` and `/socket` ignore the cookie; the local network listener has neither | "refuses every OPERATIONS entry outside the allowlist to owner, operator, viewer, client and dashboard sessions"; "refuses a write hidden in a batch, a duplicated key or a notification envelope"; "does not take the cookie as a credential on /rpc or /socket" |
| Script injection through titles, workflow or agent names | Every daemon string is a text node; strict CSP with no inline script on every response; bidirectional controls and zero-width characters removed from shown names | "puts the strict policy headers on every response under /dashboard/, refusals included"; `packages/dashboard/test/deceptive-text-2016.test.tsx`; `row-screens.test.tsx` ("renders a title made of markup as text") |
| A file a run produced acts as the dashboard, or is read by another site or another person (#2547) | Off unless `remote-files` is on; one guarded read path; a reference proves nothing; HTML and SVG are downloads, never shown; `nosniff`, `sandbox` with `default-src 'none'`, `Cross-Origin-Resource-Policy: same-origin`; fetch metadata required; session, credential, grant and run read again for every piece | `dashboard-files-2547.test.ts` (the whole file); `packages/dashboard/test/browser/files.spec.ts` in Chromium |
| Path tricks on the static files | No decoding or normalising: `%`, `\`, empty, `.` and `..` segments and anything outside a small character set are 404 before the bundle is asked | "answers 404 to every unusual path on every listener …" |
| Load: slow or large bodies, many streams, many sessions, sign-in floods | 10 second body deadline (408, connection closed, slot released as a failure); 4 KiB sign-in and 64 KiB rpc bodies (413); 4 streams a session; 32 sessions a daemon, least recently used ended; per-session read limit | "answers 408 and closes a sign-in or rpc whose body is slower than the deadline"; the deadline tests on a moved clock; "answers 413 …"; "holds a session to four event streams …"; "holds the daemon to its session cap …"; read limit in `dashboard-sessions-2006.test.ts` |
| Malformed input to the parsers | The cookie parser and the packet decoders never throw and accept nothing malformed | the two fuzzing tests |
| A hub, or a member, that is not what it says | Read-only, independently revocable member credentials; pinned host keys; workspace proof before the credential is sent; member packets checked by the same strict schemas | `link-proof-2011.test.ts`, `dashboard-fleet-2012.test.ts`, `dashboard-hub-lifecycle-2012.test.ts`; two daemons end to end in #2014 |

**Residual risks.** What the daemon cannot see or prevent, said plainly:

- **A self-made certificate's first visit.** On the local network listener without an owner
  certificate, the browser warns on the first visit; the person must compare the SHA-256
  fingerprint `orrery dashboard status` prints before accepting. A person who accepts a warning
  without comparing can be intercepted on that network.
- **A port tunnelled out by hand.** An SSH reverse forward, a VPN or a tunnelling agent on the same
  machine or subnet makes outside traffic arrive from a peer address that looks local, with no
  relay header to refuse. Authentication is still required.
- **Cookies are not port-scoped on loopback.** Another local service on `127.0.0.1` can read the
  `orrery-dash` cookie a browser holds for the daemon's port. Do not run a loopback daemon beside
  untrusted local users or local web services you do not trust.
- **The tailnet ingress trusts `tailscale serve`.** It relies on serve's `X-Forwarded-*` and
  `Tailscale-Funnel-Request` headers on the owner-only Unix socket; the suite drives a synthetic
  harness that speaks as serve, not a live tailnet.
- **Live qualification is one run.** Both routes were run once on test machines (the checklist
  below): one `tailscale serve` release, one client platform on the local network. A real Funnel
  request was not sent, so the Funnel refusal rests on the suite's synthetic harness, and pasting
  a credential was run only on the loopback listener, by a script in headless Chromium.

**Review checklist (#2020): landing on `main`, then promotion.** The owner's decision in #2020 was
to land this branch on `main` with `daemon-dashboard` still incubating, and to promote the flag to
experimental later, in a separate change. The two steps have separate gates. The live tailnet and
local network qualifications were not landing gates: they were **hard promotion gates**, and the
flag was not to be promoted until both had been run on real hardware and their results recorded
here. Both were run on 2026-12-21 and are recorded below; the flag was then promoted to
experimental.

Landing on `main`, flag incubating:

- [x] `dashboard-security-2016.test.ts` passes on the landing head, and no case in it is skipped on
      Linux.
- [x] The same suite is green in the normal and incubating CI jobs on the landing head (checked on
      the landing commit, ecf441490).
- [x] Every new browser-reachable method or route since this suite has a row above and a test in
      the suite: the last added are the two #2018 sign-in routes (allowlist changes are separately
      reviewed; see `dashboard/methods.ts`).
- [x] The mutation checks above are re-run on the landing head for the origin, host, clamp and
      revocation cases, and for the sign-in routes' guard, pre-session cookie, listener binding and
      asking limiter.
- [x] This threat model is reviewed by someone other than its author:
      [the approving review on the landing change](https://github.com/cschadewitz/orrery/pull/2183#pullrequestreview-6311106324)
      (#2183), for the default-off incubating landing.

Hard promotion gates, before `daemon-dashboard` is promoted to experimental (not required to land).
The two live qualifications were run on test machines on 2026-12-21, with the Desktop CI build of
`main` at commit 106a8169 (Desktop run 50035611762). Fixes found during qualification are in
#2306, #2318 and PR 2320.

- [x] Live tailnet qualification: through a real `tailscale serve` (1.104.7), the page was opened
      over the tailnet ingress from a second tailnet device, without a credential and then signed
      in. Without one it got the sign-in page and no data. Sign-in used owner approval in the app
      (`orrery dashboard approve`), not a pasted credential. A wrong `Host` and a wrong `Origin`
      were each refused with 403. Not run: a real Funnel request. Funnel was left off, and serve
      strips a client-sent `Tailscale-Funnel-Request` header, so a spoofed one never reaches the
      daemon. The Funnel refusal was checked live only at the daemon's ingress socket (403
      `ingress-funnel`), as in the suite's synthetic harness.
      Scope decision: on 2026-12-21 the owner accepted this daemon-side evidence in
      place of a real Funnel request for this gate. No public endpoint was turned on to check it.
- [x] Live local network qualification: from a separate Windows machine on a private link-local
      subnet, over the daemon's TLS listener. The certificate fingerprint was compared with
      `orrery dashboard status` using a TLS client on that machine before the browser's
      certificate warning was accepted (not in the browser's certificate viewer), and it matched.
      Sign-in used owner approval, not a pasted credential. A wrong `Host` was refused (403);
      requests carrying a relay header were refused, and so was a reverse proxy that adds relay
      headers. The same proxy adding no headers was not detected, as the warning says: a plain
      forward cannot be told apart. A peer outside the admitted ranges was refused.
- [x] The landing items above hold again on the promotion head: `dashboard-security-2016.test.ts`
      passes with no case skipped (43 cases, Linux); no browser-reachable route or dashboard
      method was added since landing (the one addition, the `dashboard.signin.changed`
      notification, has its row above); and the mutation checks were re-run for the origin, host,
      clamp and revocation cases and for the sign-in routes' guard, pre-session cookie, listener
      binding and asking limiter: each removed check made a named test fail.

Also run on the same test machines, though not a gate: a hub read one member running on the same
machine, reached over ssh to loopback, and its Fleet screen showed the member current, then
unreachable, then current again once it recovered. A member on another machine was not run.

## Audit

The audit trail is `audit.jsonl`, created with mode `0600` before the daemon listens. Each
line has this shape:

```json
{
  "at": "...",
  "event": "operation",
  "transport": "http",
  "actor": { "principal": "alice", "kind": "credential", "credential": "AbCdEfGhIjKl" },
  "operation": "inputs.answer",
  "target": { "requestId": "hi_…", "runId": "run_…" },
  "outcome": "succeeded",
  "remote": "127.0.0.1"
}
```

| `event`             | Written for                                                                |
| ------------------- | -------------------------------------------------------------------------- |
| `operation`         | Every mutation and decision (the "Audited" column), succeeded or failed.  |
| `authz.denied`      | An operation or resource refusal, with an internal `reason`.              |
| `authn.denied`      | A transport refusal: missing, malformed, unknown, mismatch, expired, revoked, origin, host, proxy. |
| `connection.closed` | A socket closed because its credential lapsed.                            |
| `session.opened`    | A dashboard browser session made from a credential (experimental, #2006). |
| `signin.requested`  | A browser asked to be signed in with the owner's approval (experimental, #2018). |
| `signin.ended`      | Such a request ended unclaimed: denied, voided, expired, replaced; `-unclaimed` when approved first. |
| `session.closed`    | A dashboard session ended: signed out, replaced, evicted, idle, expired, revoked by the owner (#2017), or its credential lapsed. |
| `session.tool`      | A call made with a session capability token (#1855): its toolset, subject and outcome, or why it was refused. |
| `session.token`     | A session capability token issued, bound to its subject's generation, or ended, with the reason (#1855). |

Dashboard records (experimental `daemon-dashboard` flag) use `"transport": "dashboard"` and name
the listener in `target.listener` and the session's public id in `target.session` (#2017), the
same id `dashboard.sessions.list` shows. They hold the credential id, never the credential or the
session cookie.

`transport` is `http` or `socket` for a call, `engine` for a decision the daemon makes for a run,
and `coordinator` for a read the coordinator's gateway made on behalf of a thread's owner (#1881)
or a call the daemon made as the approver of a coordinator action (#1885). Such a call's records
(the operation and any denial) carry `via: { coordinator: <threadId>, action: <actionId> }`, with
`mandate: <mandateId>` when a mandate rather than a card decided it (#1894); the actor is the
approver. The same `via` rides on the verified `actor` of the run events the call
writes and on `RunSummaryView.startedBy` and `cancelledBy`. A decision on an action is audited as a
`coordinator.actions.decide` decision, with the thread and action ids as its target.

Targets are identifiers only: run, workflow, request, work item, artifact, plan, document,
subscription, and which `always` decision was chosen. The `origin` a `runs.admit` states
(protocol 2.6, a delegating daemon's workspace, run and step) is not recorded: it is
caller-supplied and the audit log applies no secret redaction. The admission's record names
the authenticated principal and the run it made, and that run's `origin` is read from the
run itself (`runs.get`), where it is redacted like any event value. A record never contains vars, notes,
answer text, configuration text, params payloads, URLs, or any credential secret. The
credential id is public and is the only credential-related value recorded. If an append
fails, the error is reported on stderr and the next append is still attempted.

Operator mutation audit targets include allowlisted workspace/instance, command, exact decision
and service receipt correlation IDs, including IDs nested in `command.target`, `decision.live`
and resolved retry results. The actor always comes from the authenticated principal. Raw retry
keys, guard tokens, option/answer text, Request bodies, revision payloads, notes and supplied
actors are excluded. Admission/continuation lookup reads are not mutation-audited; refusals are.

## Client migration

| Client                                    | Change                                                                                      |
| ----------------------------------------- | ------------------------------------------------------------------------------------------- |
| CLI in client mode                        | Read `<authDir>/local-client.token`, or `ORRERY_DAEMON_TOKEN`; send `Authorization: Bearer`.   |
| Desktop app main process                  | Read the token file of the daemon it spawned; send it on `/rpc` and as `orrery.bearer.*` on `/socket`; re-read it once on `AUTH_INVALID`; treat close code 4401 as "re-authenticate", not as a network blip. |
| Update supervisor (`maintenance`)         | Same token file; `maintenance` needs `daemon.maintenance`, which only `owner` has.           |
| MCP adapter (`orrery mcp`)                  | Give it its own credential, never the local owner token. It reads the token from `ORRERY_MCP_TOKEN` (or the variable `--token-env` names) and refuses to start without one; never put it in arguments, URLs or committed MCP JSON. |
| Embedders calling `startDaemon`           | Pass `auth`. Use `{ mode: "loopback-unauthenticated" }` only to keep the old behavior on loopback. |
| Custom method tables                      | Every method name must be in `OPERATIONS`. An un-inventoried method is `AUTH_FORBIDDEN`.     |

## Current integration and acceptance boundary

On main `0c75d01eb0cab389ad1cbff5d1fb9a60bfe64362`, `orrery serve`
bootstraps token authentication, the CLI exposes `auth issue|list|rotate|revoke`,
the desktop daemon client supplies its credential and `orrery mcp` requires an explicit credential. The legacy
`--unauthenticated-loopback` mode is explicit and loopback-only. Authenticated
operator methods are conditionally mounted with their production sources and
audited through the same daemon boundary. The former #328 branch handoff and
`patches/328-control-integration.patch` are historical; do not apply them to
current main. The [current evidence map](archive/runtime-operator-integration.md#current-main-evidence-map)
links the implementation and executable checks.

The CLI accepts named presets with workflow/run-scope options; it does not accept
an arbitrary permission list on `auth issue`. A proposed finer read-only grant
cannot be provisioned by inventing a CLI flag or borrowing the local owner token.
The `client` preset defaults to owned runs and includes write grants. Inspecting
pre-existing user-selected runs requires a reviewed `runs: all` envelope over the
approved root workflows; that envelope includes other and future runs of those
roots. `config.read` is workspace-wide and includes raw unredacted `config.get`;
the MCP `get_configuration_status` tool uses an allowlisted projection and does
not grant raw config access.

The HTTP/WebSocket credential, operation, resource, notification, gate and audit
tests establish this contract. On that commit, CI
[run 38314046239](https://github.com/cschadewitz/Orrery/actions/runs/38314046239)
passed typecheck, lint, build, the full suite with coverage, CLI/ACP retry
acceptance and the compiled-build smoke test on Node 24. CI does not prove a
deployed runtime or an actual client's behavior; the private agent-01 deployment
and actual-Cal acceptance are recorded on
[#392](https://github.com/cschadewitz/Orrery/issues/392) and
[#393](https://github.com/cschadewitz/Orrery/issues/393), within the dedicated
single-owner setup. Actual-connector restricted-reader isolation and live/in-flight
revocation remain open and deferred in
[#598](https://github.com/cschadewitz/Orrery/issues/598); source tests and successful
broad-principal calls do not establish those acceptance boundaries.

Workflow drafts (#180) are in the operation inventory above as configuration reads
and writes. Per-principal draft ownership and its security acceptance belong to
[#180](https://github.com/cschadewitz/Orrery/issues/180), and secret references
and the raw-configuration migration to
[#336](https://github.com/cschadewitz/Orrery/issues/336), under the scope
transfer approved on 9 October; they are not #328 criteria. The
[9 October bounded contract/evidence review](archive/implementation/m10-security-contract-closure.md)
maps that split.

| `scopedPermissions.review` | `permissions.grant` | Injected owner review; also requires inputs.answer. |
| `scopedPermissions.choose` | `inputs.answer` | Opaque retained choice; save separately checks permissions.grant. |
| `scopedPermissions.inspect` | `permissions.grant` | Read-only reconciliation under original authority. |
| `scopedPermissions.cancel` | `inputs.answer` | Discard owner-local review handle. |
