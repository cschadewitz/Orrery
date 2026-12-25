# Secret use authority (#336, part B)

Part A (#920) shipped secret references with delivery switched off: `openAcpSession` refuses
a delivery without an `authorizeSecretUse` decision, and nothing in the daemon or CLI makes
one. This document defines that decision and the metadata methods it rests on. It is the
contract part B implements.

## What a grant is

A credential record gains an optional `secrets` field: the secret references its principal
may use.

```jsonc
{
  "principal": "ci-bot",
  "permissions": ["runs.read", "runs.start", "secrets.use"],
  "secrets": [
    { "secret": "github-token", "provider": "file", "host": "build-box", "binding": "h1:…" },
  ],
}
```

- An entry names a secret id, its provider, the host it is bound to **and** that host's
  endpoint binding: a digest of what decides which machine and account the host runs on
  (for SSH: `host`, `user`, `port`, `identityFile`, `sshArgs`, `sshBinary`, `remoteShell`;
  not tuning such as `workspaceRoot` or timeouts). If `orrery.config.yaml` later binds the id
  to another host or provider, or points the same host id at another endpoint, the grant
  does not follow it: the next use is refused before the host reads anything, until a grant
  names the new binding. Rotating the value at the same binding needs no new grant. Which
  machine an SSH destination actually reaches is still ssh's to verify (its host keys). `"*"` grants every reference and is what the `owner`
  preset expands to.
- Absent means none. No other preset grants any.
- Two new permissions:
  - `secrets.use`: the principal's runs may receive values for its granted references.
  - `secrets.read`: `secrets.list` and `secrets.check` (below). This is a workspace
    permission, so a restricted principal cannot hold it.
- `orrery auth issue --secret <id>@<host>` (repeatable) and `--secret '*'` write the field and
  add `secrets.use`. The id must be configured and bound to that host when the credential is
  issued; the provider and the endpoint binding are taken from the config at that moment. `rotate` keeps the grant. `revoke` ends
  it with the credential.

A secret pinned to a `destination` (#701, a review judge's own key) is granted differently:
its entry also names `"purpose": "review-judge"`, that destination and a `source` binding (a digest of the
variable it is read from), which `auth issue`
copies from the config. Such an entry covers only a judge connection's use at that
destination, and an entry without them covers only delivery to an agent. A re-pin or a change of
variable is not followed; rotating the value at the same variable needs no new grant. See [BYOK judge credentials](archive/preparation/review-judge-701/byok-credentials.md).

A pinned secret may also name its `purpose`. Absent means `review-judge`. Feedback triggers
(#1852, experimental, see [feedback-triggers.md](feedback-triggers.md)) add `feedback-source`
(the read token) and `feedback-publisher` (the publish token). An issue tracker's read token
(#349, incubating) is `tracker-source`: `orrery trackers` reads it in the owner's own process, no
grant covers it, and the daemon never reads it. A judge refuses a secret pinned
for any other purpose, and no source may be pinned for two purposes. These tokens are not
granted through `secrets` and not by `orrery auth issue --secret`, which refuses them, and
`secrets: "*"` does not cover them. A credential's separate `feedbackSecrets` field names each
use exactly: secret, provider (`env`), host and its endpoint binding, purpose, destination and
source binding. There is no wildcard. A release from before the field drops it and reads the
credential as granting none. The use is decided for the principal the grant is on (a trigger's
own), from its current credentials. The decision is made before the value is read and again,
synchronously, before it is handed over (`packages/daemon/src/auth/feedback-secret.ts`), on
one copy of the request taken on entry. A release from before `purpose` refuses a config that
sets it.

That read is a secret **eligibility** check: it cannot see where the caller sends the value. The
destination is enforced at the network hand-off. A feedback token's `destination` must be an API
endpoint written canonically (`https://api.github.com`, `https://ghe.example/api/v3`: https, no
trailing slash, query or credentials; core `canonicalApiDestination`), and the trusted
`GitHubTransport` (`@orrery/integrations/github`) names its endpoint in the same form. The
transport reads the token for each request it is about to send, paging links and redirects
included, only after checking that the URL is on its endpoint and, when it has a repository
scope, under `/repositories/<id>` or `/user`. The reader it is given, `feedbackSecretToken`,
passes that endpoint as the destination and refuses a URL off it. The publish token also goes to
git, for a push: `orrery serve` reads it the same way (the endpoint as the destination, so the pin
must be it) only right before a push that passed every gate, and only for exactly the git remote
that endpoint serves for the binding's repository (`https://github.com/<owner>/<name>.git` for
`https://api.github.com`). Git gets it on a pipe of that one process, through an inline
credential helper that answers only that remote's protocol, host and path; never on argv, in a
URL, in config on disk or in the environment ([feedback-triggers.md](feedback-triggers.md),
"Publish token to git"). This is incubating and not a certified guard: it keeps the token on one
endpoint and repository, not away from code running with the daemon's own privileges.

## The use decision

`Orchestrator.secretUse({ runId, uses })` is asked at every session open, after the catalog
and host checks and before the host reads anything. The daemon answers it like this:

1. Find the run's root and the root's workflow, and the principal recorded as owning the
   root (`OwnershipStore`, the same record run access uses). A run with no recorded owner is
   refused.
2. Verify that ownership is **durable**: it is read back from the ownership file, not from a
   pending attribution still in this process's memory. Admission flushes it before
   execution starts, so a run that got that far always has it.
3. Load that principal's credentials **now**, not the ones it had at launch. A credential
   counts only if it is not revoked and not expired. Revocation or expiry therefore stops
   the next session open.
4. Each use must be covered by **one** current credential that, on its own:
   - holds `secrets.use`,
   - has a workflow scope that includes the root's workflow, and
   - has a `secrets` grant naming that secret id with its exact provider, the host it is
     bound to now and that host's current endpoint binding (or is `"*"`).

   Two credentials of the same principal never combine: a credential scoped to another
   workflow does not lend its grant to one that lacks it.
5. Anything else is refused with `CONFIG_INVALID`, `details { secret, reason:
   "unauthorized", hostId }`. The message does not say which credentials exist.

Principals that do not come from a credential:

- **Loopback compatibility mode** (`LOCAL_PRINCIPAL`). It already holds every owner
  permission, so it gets `"*"`, but only while the daemon is running in that mode.
- **Standalone OS-user mode** (no credentials or token file). The verified OS user owns the
  config directory, and the secrets it declares, outright, so runs it durably owns get
  `"*"`. The grant is re-checked at each decision: it ends the moment a credentials file
  exists, or if the config or store directory is not owned by that user.

Where it is wired:

| Path                                                                 | Authority                                                   | Audit               |
| -------------------------------------------------------------------- | ----------------------------------------------------------- | ------------------- |
| `orrery serve` (token mode)                                             | the owner's credentials                                     | `auth/audit.jsonl`  |
| `orrery serve --unauthenticated-loopback`                               | `"*"`; that mode records no owners                          | none                |
| Local CLI in a fresh process: `run`, `submit`, `resume`, `answer`, … | the owner's credentials, or standalone OS-user mode         | `auth/audit.jsonl`  |
| `orrery agent ping` (ephemeral)                                          | none: ping never delivers                                   | none                |

A direct `orrery run` with `--cwd` or selection overrides starts without admission and so
records no owner. It does not support secret references: a step that uses one fails with
`unauthorized` before anything is read.

Every audited decision records principal, run, secret ids and outcome, never a value.

## SSH launch boundary

On an SSH host the remote shell that reads the values also starts the agent (part A). That
shell is a controlled boundary that fails closed:

- Tracing is switched off (`set +xv`) and the shell's stderr goes to `/dev/null` while any
  value is in a variable, so an `xtrace` a login profile turned on, or a shell error, cannot
  print a value or its base64. Stderr is restored only for the agent.
- After each withheld variable is unset and each agent variable exported, the shell checks
  that it took. If not (a readonly variable, for example), it reports a failure and exits
  before the agent starts, and the open fails with `AGENT_TRANSPORT`.
- Each value is reported to the wrapper in base64 for redaction. An encoder that fails or
  prints nothing stops the shell; the wrapper accepts a report only if every expected
  secret has exactly one non-empty, canonical base64 report. The agent starts only after the
  wrapper has checked them and written a go line to the shell; on any reporting failure it
  writes nothing, kills the connection, and the agent never starts.
- A secret value is UTF-8 text. A report is accepted only if its bytes decode as UTF-8 with
  nothing replaced and encode back to exactly the same bytes, so the text redacted is the
  text the agent receives; anything else is refused before the agent starts. A local host
  refuses a file that is not UTF-8 text the same way (`reason: unsupported`).
- Redaction covers each value's base64, unpadded base64 and base64url forms as well as the
  value itself.

## Lifetime

- A value is read at each session open. A `per-run` session keeps the values it was opened
  with until it closes. The next open asks the decision again.
- A resumed run asks again at its first session open. Nothing from an earlier interpreter
  is replayed.

## Metadata methods

Protocol 2.6 (`packages/protocol/src/secrets.ts`, answered by `SecretsReadModel` in
`packages/daemon/src/secrets-model.ts`):

| Method          | Permission     | Returns |
| --------------- | -------------- | ------- |
| `secrets.list`  | `secrets.read` | `{ secrets: [{ id, host, provider, description? }] }`, sorted by id. A principal whose grant is not `"*"` sees only the ids its grant names with the provider, host and endpoint binding each has now. `name` (env) or `path` (file) only with `config.read`. |
| `secrets.check` | `secrets.read` | `{ id, host, available, reason? }` for one visible reference, checked on its own host **without** reading the value. `reason` is `missing`, `unreachable`, `unknown-host` or `busy`. A reference outside the caller's grant is refused as not found (`CONFIG_INVALID`, `reason: "not-found"`) and never checked. |

How a check works:

- **Local host.** An env variable is set and non-empty; a file is a regular file, readable
  and non-empty.
- **SSH host.** One command on that host, metadata only there too. It first turns tracing
  off and sends stderr to `/dev/null` (`{ set +xv && exec 2>/dev/null; } || exit 4`); if
  the shell cannot do that, the check stops and reports `unreachable`. An env variable is
  then tested with `sh -c '[ -n "${NAME:+x}" ]'`: a child shell sees exported variables
  only, as delivery does, and `${NAME:+x}` never expands the value, so it is not printed,
  piped to another program or compared. A file is tested with `test -f/-r/-s`. Exit 0 is
  available, 3 (the test failed) is `missing`, anything else (including a connection
  failure) is `unreachable`. No output is returned.
- **Bounded.** An SSH check is one `ssh` process run for its exit status alone: its
  output is discarded, never read or buffered, and it is killed after 15 seconds. At most
  four run at once across every caller; a check past that answers `busy` at once and starts
  nothing. A reference outside the caller's grant, or a caller without `secrets.read`, never
  gets that far. Local checks are not counted.

`available: true` means **present**, nothing more: the variable is set and non-empty, or the
file is readable and non-empty. It does not prove that the value is right, that it is UTF-8
text the session can take, or that a run will be allowed to use it: that is the use decision
at session open, made from the run owner's grant, and delivery can still refuse.

The caller's principal is read at each call: in token mode its credential is re-checked, so
a revoked or narrowed grant stops showing what it no longer covers. Neither method ever
returns a value, and neither falls back to another host.

## Catalog MCP servers (#337)

The same decision, made the same way, gives a session a catalog MCP server.
`Orchestrator.capabilityUse({ runId, uses })` is asked at every session open whose step
selects one, pooled `per-run` sessions included, before anything starts, and again at each
point where the servers are delivered or used:

1. before the host is probed, with an absolute command taken at its word, so a run with no
   grant probes nothing (this one is a precondition, not the decision that counts);
2. after the probe, with what it found (below);
3. after any wait for a session slot, before the agent is spawned;
4. immediately before each request that hands the initialized agent its servers
   (`OpenSessionOptions.authorizeCapabilityDelivery`): before `session/load`, and again
   before a `session/new` that follows a load that failed or timed out. A refusal there
   stops the process, is never treated as a failed load to fall back from, and is not
   recorded against the agent's health;
5. before every prompt of the step, on the session it opened or took from the pool. A
   pooled session refused there is closed and removed from the pool, never given to
   another step.

Each use is
`{ kind: "mcpServer", id, hostId, hostBinding, definition, trustedExecutable }`, where `definition` is
`mcpServerDefinitionDigest` (`m1:` plus 32 hex digits of a sha256 over the server's
command, arguments and environment, with secret references as references).

- A credential's optional `capabilities` grant is a list of entries: `{ kind: "mcpServer",
  id, host, binding, definition }`, `{ kind: "skill", id, digest }`, or every entry of one
  kind, `{ kind: "mcpServer" | "skill", any: true }`. A wildcard never crosses kinds:
  `--mcp-server '*'` writes the server entry and grants no skill, `--skill '*'` writes the
  skill entry and grants no server, and a credential gets both only when both are given.
  The bare `"*"` a credential may already hold keeps the meaning `--mcp-server '*'` first
  gave it: every MCP server, no skill. The `owner` preset (and loopback and standalone
  mode) holds both entries; no other preset grants any. `orrery auth issue --mcp-server
  <id>@<host>` (repeatable) or `--mcp-server '*'` writes it and adds the `capabilities.use`
  permission; the definition and binding are taken from the config at that moment.
- Steps 1 to 5 above apply, with `capabilities.use` in place of `secrets.use` and the grant
  naming that server id, defined exactly that way, on the agent's host and its current
  endpoint, with one difference: **one** current credential must cover the whole selected
  set together, not each server on its own. A session is given its servers as a set, so
  two credentials granting one server each do not combine into both.
- A named grant covers a server only when its command is a trusted executable on the
  agent's host (`trustedExecutable`, `TRUSTED_EXECUTABLE_POLICY` in
  `packages/agents/src/capability-use.ts`), checked there at every delivery by one POSIX
  shell script, locally and over SSH alike:
  - the configured command is an absolute path and the file is exactly that path: no
    `PATH` search, working directory or appended extension (Windows `PATHEXT`) decides it;
  - the path is canonical: not a symbolic link, and its directory is its own `pwd -P`, so
    no link, `.` or `..` lies anywhere on it;
  - it is an executable regular file;
  - it and every directory above it up to `/` are owned by root or by the account the agent
    runs as on that host (`id -u` there), not group- or world-writable, with no ACL (`+` in
    `ls -ldn`).

  The check's own tools (`id`, `ls`) are found on a fixed `PATH=/usr/bin:/bin`, through
  `command` so no shell function stands in, in the C locale. The server's or agent's
  configured `PATH` is used only for the ordinary lookup of a bare name, which never
  confers trust.

  The definition digest pins the command text; this policy is what makes that text name
  one program: only that host's administrator, or the agent's own account, which already
  runs whatever it likes, can replace it. A Windows machine is never trusted this way, as
  its permissions are not modes this check can read. A command found by `PATH` search or
  relative to the working directory, or one that fails the policy, is covered only by
  `"*"`. `orrery auth issue --mcp-server` refuses to write a named grant for a command that
  is not absolute, or for a server on a local Windows host; a refusal for an untrusted
  executable says what a named grant requires. A refusal is `CONFIG_INVALID`, `details { kind, id, hostId, reason:
  "unauthorized" }`, audited as `capability.use`.
- Loopback and standalone OS-user mode get `"*"` exactly as they do for secrets.
- After the decision, the server's command is resolved on the agent's host to an
  executable regular file, and the agent is handed that absolute path (see
  docs/WORKFLOWS.md for what a grant covers of the arguments and environment). Any secret reference in the server's `env` is then read like every
  other reference in that session: on the agent's host, under `secrets.use`, with no
  fallback to another host.
- **Skills** are decided in the same call and the same set. A use is `{ kind: "skill", id,
  digest }`, the content digest of exactly what will be sent; a grant entry is `{ kind:
  "skill", id, digest }`, written by `orrery auth issue --skill <id>` from the skill as it is
  on disk then (refused if the catalog pins another digest). A skill's content travels in
  the prompt, so it has no host binding. Only `{ kind: "skill", any: true }` (`--skill '*'`,
  and the `owner` preset) covers every skill; a server wildcard does not.
- `agents.ping` has no run and so no owner: it starts only the agent's own inline servers.

## Ping

`agents.ping` keeps refusing to deliver (part A). Diagnostics do not need the credential.

## Out of scope

- Delegated sessions on a remote daemon (#883) resolve on that daemon under its own grants.
- The app's reference picker builds on `secrets.list` and `secrets.check`. It lands with the
  #335 desktop authoring screens, where an agent's and an MCP server's `env` are edited.
