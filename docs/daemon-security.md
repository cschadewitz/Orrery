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
| `artifacts.read`     | Artifact references, metadata and bodies.                                  |
| `workflows.read`     | Workflow definitions; `workflows.changed`.                                 |
| `runs.start`         | Start runs and use installed operator launch preflight.                    |
| `runs.control`       | Resume and cancel runs.                                                    |
| `inputs.answer`      | Answer one open gate or permission ask, once.                              |
| `permissions.grant`  | Answer a permission ask with `always`, which writes a standing rule; save a plain-language rule (`permissions.saveJudgedRule`, with `config.write` and `config.read`). |
| `claims.release`     | Release a work-item claim.                                                 |
| `plan.read`          | The plan reads; `plan.changed`. Per plan for a plan-scoped principal.      |
| `plan.write`         | Waive dependencies, decide and reopen decisions, update risks. Per plan for a plan-scoped principal. |
| `agents.read`        | Agent health; `agent.changed`; `agents.detect`, which looks for a preset's or a configured agent's command on the daemon's machine without running one or returning its path (#1370). |
| `agents.ping`        | Spawn an agent to perform a handshake.                                     |
| `config.read`        | `config.get`, which returns the configuration **unredacted**; `config.changed`; `judge.status`; `remotes.list`; `remotes.binding`; `remotes.tailnetBinding`. |
| `config.write`       | `config.set` (also requires `config.read`), `config.apply`, `remotes.enroll` (#1206).                               |
| `daemon.maintenance` | The update coordinator's admission control.                                |
| `secrets.use`        | The principal's runs may receive values for the references its `secrets` grant names (#336). |
| `capabilities.use`   | The principal's runs may be given the catalog MCP servers and skills its `capabilities` grant names (#337). |
| `secrets.read`       | Secret reference metadata (`secrets.list`, `secrets.check`), never a value. Workspace-wide. |
| `memory.read`        | Project memory reads: `memory.list`, `memory.get`, `memory.digest`, `memory.changed` (#1395, #1397, #1403; incubating flag `project-memory`). Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `memoryPermissions` so a release from before it reads the file and grants no memory access. |
| `memory.write`       | Project memory writes: `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin`, `memory.forget`, `memory.accept`, `memory.reject`, `memory.undo`, `memory.declinePin` (#1395, #1397, #1403, #1404; incubating). Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `memoryPermissions` so a release from before it reads the file and grants no memory access. |
| `coordinator.use`    | The coordinator: `coordinator.threads.list`, `coordinator.threads.get`, `coordinator.threads.open`, `coordinator.threads.close`, `coordinator.send`, `coordinator.cancelTurn`, `coordinator.stop`, `coordinator.tools.list`, `coordinator.tools.call`, `coordinator.actions.list`, `coordinator.actions.decide`, `coordinator.mandates.list`, `coordinator.mandates.revoke`, `coordinator.changed`, `coordinator.update` (#1880, #1885, #1894; incubating flag `coordinator`). Only the caller's own threads, sessions, turns and mandates. Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `coordinatorPermissions` so a release from before it reads the file and grants no coordinator access. |
| `triggers.read`      | Feedback trigger reads: `triggers.list`, `triggers.get`, `triggers.changed`, and the intake journal's `intake.list` and `intake.get` (#1852; incubating flag `feedback-triggers`). Ids, logins for display, object ids, digests, counts and reason codes; never reviewer text (except `intake.get` with `payload`, which also needs `artifacts.read`), a token, a secret id or a command line. Workspace-wide; given with the owner preset only while the flag is on, and stored in the record's separate `triggerPermissions` so a release from before it reads the file and grants no trigger access. |
| `triggers.manage`    | Feedback trigger mutations: `triggers.setEnabled` (#1852; incubating). Stored like `triggers.read`. |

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

**Feedback trigger principals (#1852; incubating flag `feedback-triggers`, not a certified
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
inputs ([feedback triggers](feedback-triggers.md)).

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
| `owner`    | All existing operator grants, including `host.telemetry.read` (#491). Grants every secret reference (`secrets: "*"`). | Unrestricted.            |
| `operator` | Existing operator grants except `config.*`, `permissions.grant` and `daemon.maintenance`; excludes `host.telemetry.read`. | Unrestricted.            |
| `viewer`   | `runs.read`, `artifacts.read`, `workflows.read`, `plan.read`, `agents.read`. | Unrestricted.            |
| `client`   | `runs.read`, `artifacts.read`, `workflows.read`, `runs.start`, `runs.control`, `inputs.answer`, `host.telemetry.read` (#490). | `{ workflows: "*", runs: "owned" }`; narrow `workflows` at issue time. |
| `coordinator` | `runs.read`, `artifacts.read`, `workflows.read`, `plan.read`, `agents.read` (#1897; offered only with the incubating `coordinator` flag). Read-only: no `runs.start`, `runs.control` or `inputs.answer` yet, and no configuration, standing-rule, secret, memory, maintenance, telemetry, plan-write, claim or agent-ping grant. | Unrestricted. |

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
Write grants come in a follow-up with the linked-daemon work (#1898, #1899), with a boundary this
daemon enforces itself and under a grant an older release cannot read as a plain write grant. The peer-collaboration workstream (#1853) reserves
`peers.participate` for this preset; it will be stored apart from `permissions`, like
`coordinatorPermissions`, so an older release reads the record as without it. Revoke it here with
`orrery auth revoke <id>`, or there with `orrery remote unenroll <id> --coordinator`; neither touches
a delegation credential for the same workspace.

The `client` preset fits an adapter or a bot, including the MCP adapter (#327): it can
launch work, steer it and answer its gates, and it sees nothing else of the workspace. It
may read the daemon machine's advisory CPU, memory and disk (`operator.hostResources`).

Starting with `requestId` additionally requires `plan.read`; `workItemId` requires both
`plan.read` and `plan.write`, because execution reads these documents and can settle a plan
item. Restricted callers therefore cannot attach either link. Existing and guessed IDs
receive the same `AUTH_FORBIDDEN` before admission or document access.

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
| `operator.submitRequest` | `runs.start` | Also requires `plan.write` before validation; current target, workspace Request admission and authorized workflow. | mutation |
| `operator.admitRun` | `runs.start` | Current target, authorized workflow and linked Request/work-item grants. | mutation |
| `operator.admission` | `runs.start` | Current target and own operation in this workspace; original grants/resources, including `plan.write` for Request receipts. | — |
| `operator.reconcileAdmission` | `runs.start` | Same receipt authority; attachment separately requires current execution authority. | mutation |
| `operator.cancel` | `runs.control` | Current target, then existing guarded `runs.cancel` checks the exact run. | mutation |
| `operator.answer` | `inputs.answer` | Current target, then existing guarded `inputs.answer` checks the exact durable or live decision. | decision |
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
| `templates.assign` | `config.write` | additionally config.read; reviewed YAML node assignment and new workflow version | mutation |
| `templates.publish` | `config.write` | additionally config.read; guarded catalog and generation Apply | mutation |
| `templates.delete` | `config.write` | additionally config.read; removes one reviewed template file inside the configuration directory, refused while any step or template uses it, and never rewrites a reference (#1378) | mutation |
| `templates.rename` | `config.write` | additionally config.read; rewrites one reviewed template's id and every use of it (workflow steps, partial includes in templates and workflow text) inside the configuration directory under the review token, refused while a configured source cannot be checked or a use cannot be rewritten exactly; activates one generation and restores every file on refusal (#1606) | mutation |
| `workflowDrafts.get` | `config.read` | the caller's draft, or another principal's read-only; published layout | — |
| `workflowDrafts.listNew` | `config.read` | where a new workflow's file would go, and every never-published draft's id, name, path and owner (#1373) | — |
| `workflowDrafts.create` | `config.write` | additionally config.read; a draft of a workflow that does not exist yet, in `.drafts/new/` under the configuration directory, refused when the id is registered, drafted or a file is at the target; publish creates the file exclusively and never overwrites (#1373); a starter (#1377) also brings prompt templates, each written the same way and never over a template already in the workspace | mutation |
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
| `remotes.list` | `config.read` | workspace-wide; the active configuration's delegation remotes with their pinned fingerprints and enrollment record (credential id only, never a token) (#1206) | — |
| `remotes.binding` | `config.read` | workspace-wide; one remote as it resolves now and an opaque hash over its entry, credential file, credential id, enrollment record and pins (never a token); `remotes.enroll` with it as `expect` refuses a remote that changed since, before contacting it (#1229) | — |
| `remotes.tailnetBinding` | `config.read` | as `remotes.binding`, plus the tailnet node ID and name a remote is bound to (2.21, `tailnet-hosts` flag only); the only read a bound remote is reviewed through: `remotes.binding`, and `remotes.enroll` without `expect`, refuse one (reason `tailnet-bound`) (#1229) | — |
| `remotes.enroll` | `config.write` | additionally config.read; workspace-wide; absent on `--read-only`; refused unless the daemon still holds a first-run workspace's writer fence; pins the host keys the caller gave and saves (pasted) or has the remote issue the credential under the enrollment lock, as `orrery remote enroll` (#1206); with `expect`, refused before anything is contacted, saved or issued unless the remote still has that binding (#1229); the audit target is the remote `id` only | mutation |
| `memory.list` | `memory.read` | workspace-wide; only with the `project-memory` flag on; shared entries and the caller's own person's, decided from the exact credential (memory-people.ts); another person's entries are never listed (#1397) | — |
| `memory.get` | `memory.read` | as `memory.list`; another person's entry answers not found (#1397) | — |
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
| `triggers.list` | `triggers.read` | workspace-wide; only with the `feedback-triggers` flag on and a triggers source; a page of bindings with their state, source health, intake counts and lane counts; at most 256 KiB an answer; read from the stores alone, never writes (#1852) | — |
| `triggers.get` | `triggers.read` | as `triggers.list`; one binding with a page of its lanes, recent batches, dispatch receipts and effects, every list capped and its omissions counted; never reviewer text, secret ids or command lines (#1852) | — |
| `intake.list` | `triggers.read` | workspace-wide; only with the `feedback-triggers` flag on and an intake source; one binding's observations in journal order, paged by `observationSeq`; envelopes only, never the text or where it is kept; moves no consumer cursor (#1852) | — |
| `intake.get` | `triggers.read` | as `intake.list`, one observation; with `payload: true` also needs `artifacts.read` on the caller's current credential, checked before any text is read and again after it is read, just before it is answered, else refused; the text goes only with the requested observation of the requested binding, verified against its content digest, and only if one snapshot of both, read after the text and as the last await, shows the binding at the same generation and the observation unchanged; the text is untrusted data (#1852) | — |
| `triggers.setEnabled` | `triggers.manage` | workspace-wide; only with the `feedback-triggers` flag on and a triggers control source; absent on `--read-only`; pauses or resumes a binding by compare-and-swap at the revision the caller read (else `REVISION_STALE`, nothing written or cancelled), on the binding store's rules (an enrolling binding, or any suspended one, is refused, so a suspension is never replaced by a pause); `cancel` (pause only) is refused before any write unless the daemon can list and cancel the binding's runs as its trigger principal; after the pause is durable it cancels exactly the runs the lanes held, of batches sealed at or before that revision, and only if the binding is still paused at the pause's revision; the audit target is the `bindingId` (#1852) | mutation |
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
| `agent.changed`                                                                                | `agents.read`                                          |
| `config.changed`                                                                               | `config.read`                                          |
| `plan.changed`                                                                                 | `plan.read`, and the plan in the plan scope            |
| `workflows.changed`                                                                            | `workflows.read`, and the workflow in scope            |
| `memory.changed`                                                                               | `memory.read`, and the change touched a shared entry or the caller's own (only with the `project-memory` flag on) |
| `coordinator.changed`, `coordinator.update`                                                    | `coordinator.use`, and the thread is the caller's own (only with the `coordinator` flag on) |
| `triggers.changed`                                                                             | `triggers.read` (only with the `feedback-triggers` flag on) |
| anything else                                                                                  | withheld                                               |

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
  are listed. Only a method table that never applies the scope is filtered after the fact, as
  before: slower, never wider.
- **Artifact path protections are unchanged.** The guard only decides whether
  `artifacts.get` runs at all. The read model still serves bodies from the store, never from
  a caller-supplied path.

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

### The coordinator's gateway

The coordinator's host session (#1881, incubating flag `coordinator`) calls no transport. Its
tool calls reach the gateway through a binding to its own thread and session, which can list and
call the gateway's tools and nothing else, carries no credential, and is refused once the session
ends. The gateway calls the guarded method table itself, as the thread's owner: under that
person's current credential, checked again on every call, with its permissions intersected with
the coordinator's reads (`runs.read`, `artifacts.read`, `workflows.read`, `plan.read`,
`agents.read`). It offers only `read` tools of the operator registry whose method and collection
need nothing outside that set. Each such call is checked and audited like any other, with
`transport: "coordinator"`.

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
(with the experimental `tailnet-hosts` feature). It refuses to start unless token authentication is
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
