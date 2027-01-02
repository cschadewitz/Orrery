# Feedback-triggered workflows (experimental)

This page is for owners who turn the feature on, and for contributors and reviewers. It describes
how Orrery picks up a pull request review on an enrolled GitHub repository and addresses it without
a person starting, approving or publishing the run.

**Status: experimental, and not a certified guard.** Everything is behind the experimental flag
`feedback-triggers` (tracking issue #1852), off by default. An owner opts in for one daemon, in
`orrery.config.yaml`:

```yaml
experimental:
  feedback-triggers: true
  codex-app-server: true # the only agent driver a trigger's run accepts
```

or with `ORRERY_EXPERIMENTAL=feedback-triggers,codex-app-server` where the daemon and `orrery triggers` run.
`experimental:` waits for a restart of the daemon. The daemon logs the feature's warning when it
starts with the flag on, and the app shows it before it saves a change that turns the flag on.

**Start small:** enroll a scratch repository first, with a read and a publish token scoped to that
one repository. To pause it, use **Pause** on its card in the app (**Runs**, then **Triggers**) or run
`orrery triggers disable <bindingId>`.

With the flag on, `orrery serve` (not `--read-only`, with an auth directory) runs the intake poller
and, beside it, the batcher, dispatcher, recovery sweep and publishing sweep (the "Daemon" row
below). They hold no lease and do nothing while no repository is enrolled. A batch is published
only on input-bound verify evidence, which needs Linux with the system's bubblewrap,
`feedbackTriggers.verifyIsolation` set, and a host that offers it ("Sealed verify" below). A
candidate that then passes every publisher gate is pushed to `github.com` over HTTPS with the
binding's pinned publish token, when that token is granted and readable ("Publish token to git"
below); otherwise the push is held. **So with the flag on, sealed verify set and offered, and a
repository enrolled, `serve` will push to that repository's pull request branches.** One live round
on a scratch repository has done so ("Live trial" below). The design may change before the flag is
stable.

This page replaces the architecture note on the `codex/triggered-workflows-proposal` branch
(`docs/preparation/triggered-workflows/architecture.md`). That note stays on its branch as history.

## What it does

The owner enrolls a GitHub repository once and gives Orrery two tokens: one to read and one to
publish (two different secrets; a binding naming one for both is refused). After that, Orrery acts on a review from an enrolled reviewer when the pull request is
open, is not a draft, and has its head branch in the same repository. The review must be
`CHANGES_REQUESTED` or `COMMENTED`. Orrery then:

1. polls the review, records it in an intake journal, and batches it per pull request;
2. admits one `address-feedback` run through the existing retry-safe admission
   ([admission-retry.md](admission-retry.md)), in an owned root worktree
   ([root-worktree-isolation.md](root-worktree-isolation.md)), at the exact head it checked;
3. lets the agent edit files only, then runs the fixed verify commands as `command` steps;
4. commits as trusted daemon code if verification passed, pushes to the pull request's own
   branch with an exact expected-head lease, and posts one summary comment that mentions the
   reviewer. The push is held unless verify ran on bound inputs (see "Limits").

A person is needed only to enroll a repository, to rotate a token, and when Orrery holds a
batch by rule.

## Setting up a host

Enrollment checks the workspace's execution profile, and part of that profile is the shipped
`address-feedback` workflow with its template. The config must name both:

```yaml
workflows: ['workflows/**/*.yaml', '${ORRERY_RELEASE}/workflows/address-feedback.yaml']
templates: ['templates/**/*.md', '${ORRERY_RELEASE}/templates/**/*.md']
```

A managed server ships them under `${ORRERY_RELEASE}`. The desktop packages ship them beside the
starters (`resources/starters/workflows/address-feedback.yaml` and
`resources/starters/templates/feedback/address.md`; on the Linux package that is
`/opt/Orrery/resources/starters`); point the config at those, or copy them into the workspace.
It is not offered as a starter in the app. Without it, enrollment refuses
`profile-unsupported` and says where the files are (#2325).

Run `orrery triggers enroll github …` with the source secret's variable set (see "Enrollment"
under "How it is built"). Enrollment may be the first command that writes a new store; it stamps
the store format as `serve` does, so the first `serve` after it opens the store in place (#2326).

If the agent is Codex signed in with ChatGPT, see "Codex and ChatGPT sign-in" under "Limits".

## Limits

These are the defaults agreed on #1852. When a limit is reached, the lane says so and keeps its
events. Nothing is dropped silently.

| Limit | Default |
| --- | --- |
| Active runs per pull request | 1. This is a fixed rule: a lane has at most one active batch. |
| Active feedback runs per repository | 2 |
| Batches per pull request per day | 6 |
| Rounds without an approval or a human-authored commit | 3, then the lane holds with `round-limit` |

A run that fails or is refused, or is interrupted, before anything is pushed holds the lane
`run-interrupted`: the lane says why and Attention lists it, the run is linked from the lane's
batch, and the next accepted review seals a new batch from the current head. It is not counted as
a round, since nothing reached the pull request, but it still counts against the day's batches
(#2327).

Other bounds, also visible when reached. These are proposed, not among the #1852 decisions, and
may change with the slice that implements each:

- Polling runs every 60 seconds, with jitter.
- At most 50 open pull requests are tracked per repository.
- A scan reads at most 100 reviews and 1,000 comments per pull request.
- A batch holds at most 64 KiB of feedback.
- A batch seals 60 seconds after its last event, and at most 5 minutes after its first.

V1 dispatches only on reviews and their inline comments. Approvals, pending reviews,
conversation comments, pushes and check results do not trigger a run.

**Publication needs bound verify inputs.** When the daemon gives the address-feedback source a
host that can bind them (`systemFeedbackVerifyIsolation`: Linux, the system's bubblewrap, a
toolchain it names, and a probe that passes), verify does not use a checkout. It writes the
agent's snapshot tree by object id into a fresh directory, proves the directory against the tree
file by file, runs prepare there in a namespace of its own (writable, no network), proves the
tracked files again and digests the whole directory, then runs each verify command there
read-only with scratch of its own (see "Verify inputs" below). A receipt says
`assurance: "input-bound"`, with the inputs it ran on, only when Orrery's own runner ran it and
the directory's digest did not change; the candidate says so only when every receipt does, on
the same inputs. The publication evidence reader takes that mark only from the run's own verify
and candidate steps, and the gate also requires one inputs digest across every receipt.

Anywhere else (no bubblewrap, not Linux, a toolchain or probe refused, or a snapshot with a
submodule) verify runs as before in a fresh, writable checkout of the snapshot, and every receipt
and the candidate are recorded as `assurance: "provisional"` (candidate artifact `v: 2`): ignored
files the commands read (prepare's outputs among them) are not bound, and a tree that is the same
before and after a command does not show what the command read. Provisional evidence is not
publication authority. Publication reads such a candidate, and an unmarked earlier one (`v: 1`)
the same way, and holds the push with `verify-provisional`: the effect is `held`, the lane holds
with an Attention item, nothing is pushed, and the summary comment says why and makes no claim
about verification. A push already open in the outbox (pending or uncertain after a crash) is
never sent again on provisional evidence either: the sweep reads the remote and records a push
that did land, but one that never did stays open, blocked with `verify-provisional`. The same
holds when the run's report or its candidate is missing (`no-candidate`): the open push is read
first, and the lane and its summary comment wait until it is settled. `orrery serve` runs these
stages and gives verify a host that binds its inputs only with sealed verify set and offered
(below); otherwise every candidate is provisional and every push is held `verify-provisional`.

### Codex and ChatGPT sign-in

A Codex signed in with ChatGPT turns on its `apps` feature, which starts the `codex_apps`
connector server in every thread. Orrery refuses a server it did not configure, so in the first
live trial the run was refused before any edit. Orrery now starts Codex with that feature off
(#2328). A managed Codex config that turns it back on still refuses the session; set
`apps = false` under `[features]` there.

### Sealed verify

An operator setting, off unless written in the workspace configuration, and read only with the
flag on, when `orrery serve` starts:

```yaml
feedbackTriggers:
  verifyIsolation:
    # Directories beyond the system's own that a verify command may read, read-only:
    # a language runtime's install, say. [] for none.
    toolchain: [/opt/node]
    # Optional: directories inside the work directory that each verify command gets
    # empty and writable. Everything else there is read-only.
    scratch: [node_modules/.vite-temp]
```

- **Absent** (the default): `serve` asks the host nothing. Verify runs in a checkout, its evidence
  is provisional, and every push is held with `verify-provisional`, as before the setting.
- **Set**: `serve` asks the host once, at its start, with `systemFeedbackVerifyIsolation({ toolchain, scratch })`:
  Linux, the system's bubblewrap, every toolchain directory acceptable, and a probe that passes.
  Available, the stages give verify that host (`verifyIsolation`), and verify runs on bound inputs
  ("Verify inputs" under "How it is built"). Anything else is unavailable: nothing changes from
  absent, and `serve` logs a warning with the reason (not Linux, no bubblewrap the system
  installed, a toolchain directory refused and why, or a probe that did not pass). Only the host's
  own answer makes it available; the setting never makes verify run any other way. An edit applies
  when `serve` restarts.
- **The configuration** refuses a toolchain directory from its spelling: a relative or
  unnormalized path; `/`; `/opt`, `/usr`, `/usr/local`, `/proc`, `/sys` or `/dev` whole, or above
  them; `/etc`, `/home`, `/root`, `/var`, `/tmp`, `/run`, `/srv`, `/mnt`, `/media` or
  `/usr/local/etc`, or above or inside them; more than 16, or one twice. `serve` checks each again
  where it runs (`feedbackToolchainProblem`: a real directory with no link on the way, not the
  daemon's own home or temporary directory), against the same lists.
- **`scratch`** (#453) is for tools that must write beside what they read, such as vite's
  `node_modules/.vite-temp` or a `coverage` directory. Each is a tmpfs of the command's own (in
  memory): empty when the command starts, gone when it ends, never seen by the next one. After
  prepare, Orrery makes each directory if it is missing, and the receipt lists them. Verify fails
  if one holds anything already, is or holds a file the snapshot tracks, or is reached through a
  link, so a scratch directory never hides an input. The configuration takes at most 16, relative
  to the work directory, none inside another and none in `.git`. It is not a quota: sealed verify
  limits neither memory nor processes, and what a command writes in scratch uses the host's memory.
- **`orrery triggers status`** says after the bindings whether this host offers it: not set; set
  but unavailable, with the reason; or available, with bubblewrap's version and the toolchain
  (`sealedVerify` in `--json`). It asks the host as `serve` does, with the configuration file as it
  reads now: the file is read and parsed, nothing is written to the workspace or the store, and the
  probe uses a scratch directory of its own under the system's temporary directory, removed when it
  ends. So it can differ from what the running daemon decided at its start; the daemon's log says
  that.

#### Repositories with dependencies

Prepare has no network, so it installs from a package store already on the host, named in
`toolchain`. Orrery does not fill that store. Do it as the host's administrator, outside a run,
from a lockfile you trust, and again whenever a pull request changes the lockfile: until then
prepare fails for that pull request and nothing is pushed.

| Tool | Fill the store (network) | `prepare` vector (no network) |
| --- | --- | --- |
| pnpm 12 | `pnpm fetch --store-dir /opt/deps/pnpm` | `pnpm install --offline --frozen-lockfile --frozen-store --trust-lockfile --store-dir /opt/deps/pnpm` |
| npm | `npm ci --ignore-scripts --cache /opt/deps/npm` | `npm ci --offline --ignore-scripts --cache /opt/deps/npm` |
| Go | `GOMODCACHE=/opt/deps/go go mod download` | none; verify with `env GOMODCACHE=/opt/deps/go GOPROXY=off GOTOOLCHAIN=local go test ./...` |

- Put the store under `/opt`, writable by its administrator only: `/var`, `/srv`, a home and
  `/tmp` are refused as toolchain directories. `toolchain` for the first row is
  `[/opt/node, /opt/deps/pnpm]`.
- pnpm's `--frozen-store` opens the store read-only. `--trust-lockfile` skips its supply-chain
  policy check, which needs registry metadata; `pnpm fetch` made that check when the store was
  filled, on the lockfile it was given.
- The same prepare also runs first in the agent's checkout, in Codex's sandbox, where an install
  script that starts another program can be refused (`spawnSync … EPERM`). Hence npm's
  `--ignore-scripts`.
- What prepare installs into the work directory is in the receipt's digest. A store that a verify
  command reads directly, as Go does, is named but not digested, like the rest of the toolchain.
- If a verify command fails because it cannot write (`EROFS`, or Node's `ENOENT … mkdir`), name
  that directory in `scratch`. vitest and vite need `node_modules/.vite-temp`.

#### What sealed verify does not cover

The toolchain is named, not digested: whatever is in those directories,
and in the system's own, a verify command can read and run, read-only. Verify commands, prepare
included, have no network but loopback, so a prepare that downloads dependencies fails
("Repositories with dependencies" above). Linux only. A process of the same user outside the
namespace could still change the work directory while a command runs. Experimental, not a certified
guard.

What it does not approve by itself: publication. With sealed verify available, a candidate can
pass every publisher gate, and is then pushed with the publish token ("Publish token to git"
below). Without a token for that remote (not granted, not readable, or a remote the token's pin
does not serve), the publisher never pushes to a remote other than a local `file:` one: the push
is held with `publisher-secret-unavailable` before anything is sent, the lane is held with an
Attention item, and the summary comment says why. An open push is then only read, never sent
again without one.

## What it is not

- **It is not a certified execution guard.** V1 accepts one execution profile: a local Linux
  daemon with `git-worktree` and `isolateRoots: true`, and an agent on the experimental
  `codex-app-server` driver with no shell, no network, no MCP servers and no secrets.
  [agent-support.md](agent-support.md) certifies no agent at tier C. The hard boundary for what
  lands on a branch is the publisher's rules below, not the agent's sandbox.
- **Verify commands run code the agent just edited.** `pnpm test` and the like execute the
  workspace's scripts and tests after the agent changed them, before any publisher gate. Fixed
  argv does not make what they run trusted. On a host that binds verify inputs they run in a
  bubblewrap namespace with no network, no capabilities, a cleared environment and of the host
  only the toolchain named under "Verify inputs"; that toolchain is named, not digested, and a
  command's output is returned, so it is not a secret boundary for what an administrator put
  there. Anywhere else they run on the host with the daemon's rights, and full isolation from the
  daemon's environment and credentials stays with #449 and #453.
- **It never merges** and never approves, dismisses, resolves, closes or edits a pull request.
  It never force-pushes, deletes a ref or pushes a tag. It pushes only to the enrolled pull
  request's own head branch, and never to the default branch or a protected branch pattern
  (default `main`, `release/*`).
- **It will push to your pull request branches.** An edit that is wrong but passes verification
  can land on a pull request branch. It reaches `main` only through your normal merge.

## How it is built

| Part | Rule |
| --- | --- |
| Identity | Decisions use provider numeric ids: the repository, the reviewers, the token's own account, and each review and comment. They also use git object ids. Logins and names are for display, never used to grant or select anything. The one comparison only fails closed: if the repository's name stops matching the workspace's fetch remote, the binding suspends. A fork's pull request is excluded because its head repository id differs. |
| Enrollment | One binding per repository per workspace. `orrery triggers enroll github` resolves the repository, the reviewers and the source token's own account to ids on `https://api.github.com` (`githubEnrollmentDirectory` in `packages/cli/src/commands/triggers.ts`; `GET`s only; GitHub Enterprise is not served yet). It runs in the owner's own process before the trigger principal exists, so it reads the source token from **its own** environment: run it with the source secret's variable set, as `serve` has it. That read (`feedbackEnrollmentToken`) makes the catalog's checks only (pinned for `feedback-source` to exactly the transport's endpoint, `provider: env` on a local host, not aliased; before the read and again before the hand-off), refuses a URL off the endpoint before anything is read, and is never used by the daemon, which reads only for a principal. The publish token is not read at enrollment; a missing one holds the first push (`publisher-secret-unavailable`). Enrollment then verifies the execution profile, records its digest, and issues a restricted trigger principal. The principal's credential carries the token grant (`feedbackSecrets`) for exactly the binding's two secrets, each as the catalog pins it then; a secret that is not pinned for its role refuses enrollment before anything is stored, and a credential whose grant names any other use is not the trigger's (`principal-revoked`). It takes a baseline before it enables the binding. A credential issued before the grant existed, or a grant for a secret re-pinned since, reads no token. `orrery triggers enroll --update` does not fix that: it re-verifies the profile and keeps the credential it has. Only a new enrollment issues a credential: `orrery triggers disable`, then `orrery triggers unenroll` (which revokes the old credential), then `orrery triggers enroll github …` (a new grant and a new baseline; nothing from before it is dispatched). |
| Baseline | Reviews that exist at enrollment are recorded as `baseline` and never dispatched. There is no backfill. A binding with a partial baseline stays `enrolling`; if enrollment stops (a token revoked, the baseline cannot complete), it is `suspended` with the reason and no baseline, and a person can disable it before its baseline completes. Only an `enabled` binding needs a complete baseline. `baselineRepository` in `@orrery/integrations/github` takes it: every review and inline comment on the open pull requests, from any account, as ids and digests without text. It then writes a baseline record with those pull requests and the highest pull request number of any state. An edit of a baselined item stays `baseline`. A pull request at or below that number that was not in the baseline (closed at enrollment) has what it holds baselined the first time a scan reads it in full. Feedback that arrives during the baseline scan is either in it or new afterwards. |
| Profile digest | The digest covers the workflow, agent, driver, sandbox, permission rules, workspace settings and the prepare and verify vectors. It is checked again at sealing and before admission. If it changed, the binding suspends with `profile-changed` until `orrery triggers enroll --update` accepts the new digest. |
| GitHub client | `@orrery/integrations/github`: a transport and a read-only client that only sends `GET`. It reads repositories, pull requests, reviews and comments by numeric id (`/repositories/{id}/…`); names are resolved to ids once, at enrollment. It reads the token at each request and never sends it off the configured endpoint, including through a paging link or a redirect. It does not retry. A failure has a kind and, for a rate limit, the provider's `retryAt`. Lists stop at a bound and report `complete: false` past it. An answer that does not match the API fails the call. |
| Tokens | The read and publish tokens are `secrets:` entries with `provider: env` on a local host, pinned to a `destination` with `purpose: feedback-source` or `feedback-publisher` ([secret-use-authority.md](secret-use-authority.md)). They are read for one principal only, and only when one of its current credentials has a `feedbackSecrets` entry for exactly that use. Each read checks the grant and the catalog again. That read is an eligibility check; the destination is enforced where the value is handed to the network: `GitHubTransport` reads the token per request (paging links and redirects included) only for a URL on its endpoint and, when scoped, inside one repository, and `feedbackSecretToken` checks that endpoint against the pin. A pin is a canonical endpoint URL (`https://api.github.com`). Git gets the publish token only as below. Agents never receive them, and a judge refuses them. Experimental; not a certified guard. |
| Publish token to git | `feedbackPublisherToken` (`packages/cli/src/feedback-pipeline.ts`) and `GitPublisher` (`packages/engine/src/triggers/publish/git-publisher.ts`). The publisher asks for the token only for a network remote, only right before a push, once every publisher gate passed and the authority and lease were checked again at the push, and before it reads an open push's remote; a push held before that opens no secret. After the token is read, the authority (binding revision, ref, remote) and the publisher lease are checked once more before git starts; if any changed, the token is dropped and the push is held (an open one stays open), nothing sent. `FeedbackPublication`'s resolver also reads only for the binding at the batch's revision. `serve` answers with the binding's `feedback-publisher` secret, read for its trigger principal through `feedbackSecrets` (grant and catalog checked again, destination the API endpoint, which must be the pin), and only when the remote is exactly the git remote that endpoint serves for the binding's repository: `https://github.com/<owner>/<name>.git` for `https://api.github.com`, and none for any other endpoint (GitHub Enterprise is not served yet). The token reaches each git process that contacts the remote (push, `ls-remote`, `fetch`) on a pipe at its descriptor 3, read by an inline credential helper (`credential.helper` reset first, so no stored helper is asked or written) that answers only a `get` for exactly the remote's protocol, host and path and ignores `store` and `erase`. It is never in argv, the remote URL, git config on disk, the environment, the repository, the outbox or the logs, and any copy in git's output is replaced before the result is kept. Missing, refused, unreadable or spanning lines: the push is held `publisher-secret-unavailable`, nothing sent. The publish token is also how an open push's remote is read (the publisher's existing reconcile path); an open push is sent again only on the existing rules (same candidate, input-bound evidence, the authority now). Not on Windows: there the token is never handed over, and the push is held. It does not stop a process with the daemon's own user from reading the pipe while git runs. Experimental; not a certified guard. |
| Intake journal | The ninth store seam, `IntakeJournal` on `DurableInbox` ([store contracts](contracts/store-contracts-v1.md#9-intake-journal-intakejournal-experimental-flag-feedback-triggers)). The payload is synced first, then the record, then the checkpoint. A record is unique on `(repositoryId, bindingId, kind, nativeId, contentDigest)`, so each binding of a repository keeps its own observations and baseline. Reviewer text lives only in protected storage. Reader paths never write. |
| Reconciler | `reconcileRepository` in `@orrery/integrations/github` scans one repository once. It refuses a binding without a baseline. It reads the repository by id and stops with `repository-mismatch` if the name changed. It skips fork pull requests, and drops items from accounts that are not enrolled reviewers without journaling them. It routes each observation **before** journaling it, through an injected router (the engine's, which must fail closed): only what the router accepts is journaled `accepted`, with its payload; the rest is `suppressed` with the router's reason, or dropped. So a consumer of `accepted` rows never sees one whose routing is not already in the same record; the verdict is recorded once per observation. An edit is a new observation, a dismissal (of a review, or of an inline comment's review) is `suppressed` with `review-dismissed`, an inline comment whose review was not read as submitted is skipped until it is, and text over 64 KiB is `suppressed` with `batch-too-large`. An item is tombstoned as `event-deleted` only when it is missing from a list that was read in full. A list over its bound or a failed request implies nothing, and the scan then writes no checkpoint. A checkpoint follows the generation read before the scan began, so a scan that another one overtook is refused instead of writing over a newer checkpoint. |
| Poller | `FeedbackIntakePoller` in `@orrery/integrations/github`, started by `orrery serve` only with the flag on, when it may write its store and has an auth directory. It holds the `feedback-intake` lease, so a second daemon on the store stands by. Each holding of the lease is a tenure: a scan captures it, and takes a repository's journal fence, writes a journal record, or enables or suspends a binding only inside the lease store's exclusion for that tenure (`withOwnership`), held from the proof that the tenure is still current until the write is durable, so no takeover comes between the two. The lock order is the lease store's, then the journal's; the journal's guard checks only the process's own view of the tenure. A worker whose tenure ended while it waited (a token lookup, a request) takes no fence and commits nothing, and its requests in flight are aborted. Every 60 seconds with jitter it scans at most 10 due enabled or enrolling bindings, round-robin. An enrolling binding gets its baseline and is then enabled. The source token is checked per request, for the binding's trigger principal, with the transport's endpoint as the destination and the transport scoped to the binding's repository. Before anything is journaled `accepted`, the engine's router decides on the binding as the store has it now; a binding gone or at another revision suppresses. Orrery's own comments are not yet known to the router here (the effect outbox is not wired), which is safe only while conversation comments are not read. A rate limit waits for the provider's retry time; other failures back off exponentially up to 30 minutes. A renamed repository, or an enabled binding whose journal has no baseline, suspends the binding. Each binding's health (state, reason, last scan, last complete scan, next scan, failures, counts, saturation) is kept in memory; nothing reads it over the protocol yet. The batcher's journal cursor is written through the poller (`advanceCursor`), the same way: inside the current tenure, with its journal fence for the repository, so a daemon that does not poll a source moves no cursor on it (`REVISION_STALE`, `fenced`). One tenure takes each repository's fence once, so a scan and a cursor write never replace each other's. |
| Daemon | `startFeedbackTriggers` (`packages/cli/src/feedback-pipeline.ts`), from `orrery serve`: the poller, and the stages after it on the same token service, journal and binding store (`createFeedbackPipeline`). Every 30 seconds, while this process holds the `feedback-dispatch` lease and no other live process polls the store, it runs the batcher and the dispatcher for each enabled binding of the workspace, then one recovery sweep and one publishing sweep. Each holding of the lease takes the next lane fence from a durable counter (`<store>/feedback/dispatch.json`), so a daemon that lost the lease writes no lane its successor wrote, and fences each repository's effect outbox for that holding. Reads and the summary comment use the binding's own tokens, read for its trigger principal at each request; git gets the publish token only as "Publish token to git" says. With sealed verify set, the host is asked once at the start, and verify gets its `verifyIsolation` only when it is offered. Lanes, batches and intents are under `<store>/feedback`, outboxes under `<store>/effects`, and the comment tag key is `auth/feedback-effect-key` (32 bytes, created once, never replaced). A binding's failure is logged by id and leaves the others to run. Experimental; not a certified guard. |
| Router | A pure function with a rule version. It returns accept, suppress or drop, each with a reason code. |
| Lane and batch | One lane per `(workspaceId, repositoryId, prNumber)`. A lane is written only by compare-and-swap under the dispatcher lease's fence. A sealed batch cannot change, and its id is the digest of its content. Feedback that arrives during a run goes to the next batch. If the head moves before admission, the batch is superseded. |
| Dispatch | The intent (the exact admission command and an idempotency key from the batch id) is persisted before the call. A replay gets the original admission back. The launch vars must name the intent's own batch, repository and pull request. An unknown outcome keeps the lane occupied with its batch (`uncertain`), and no timeout frees it. A claim that a later pass finds still unfinished under the key (a daemon killed mid-admission) is left `uncertain` for the recovery sweep, which reconciles the original admission and never admits another. |
| Verify inputs | `packages/engine/src/triggers/verify-inputs.ts`, used by the verify step only when the source carries `verifyIsolation`. The snapshot tree is written by object id (`git checkout-index` from a private index, no hook, filter or attribute conversion, no `.git`) and proved against the tree independently, every file hashed as a git blob. Commands run through the system's bubblewrap: user, pid, ipc, uts and network namespaces of their own (loopback only), no capabilities, a cleared environment, the work directory read-only (writable for prepare; the `scratch` directories the operator names are empty tmpfs mounts in it), `HOME` and `/tmp` on tmpfs, a read-only root. Of the host only the system's program and library roots (with `/usr/local` covered empty), the dynamic linker's and alternatives' entries of `/etc`, and the toolchain directories the daemon names (`feedbackTriggers.verifyIsolation.toolchain` under `serve`; never `/etc`, `/opt`, `/usr` or `/usr/local` whole, a home, `/var`, `/tmp` or `/run`) are there, read-only. A probe shows the mount table holds exactly those, read-only, before the host is offered. Not covered: the toolchain is named, not digested; a process of the same user outside the namespace could change the work directory while a command runs (it is digested again afterwards, which shows a lasting change only); Linux only. |
| Publisher gates | Before a push, all of these must hold: every verify step exited 0; its receipts and the candidate are `input-bound` on one inputs digest, as recorded by the run's own verify and candidate steps (otherwise the push is held with `verify-provisional`); the candidate's parent is the batch head; no protected path is touched (`.github/**`, Orrery config and permission files, and any paths the binding adds); the diff is within its bound and holds no configured secret value (the catalog's values are read only for this check, once every check before it passed, so a push already held opens no secret; values that cannot be read hold the push as `secret-in-diff`); the binding is current. At the push, the publisher also needs the publish token for any remote but a local `file:` one, read only then (`publisher-secret-unavailable`; nothing is sent). If any fails, the batch is `held` with an Attention item. |
| Effect outbox | Each push or comment intent is synced before the call. Each gets one outcome: `success`, `failed`, `uncertain` or `held`. A push is decided by object identity after a lost reply. A comment carries a hidden HMAC tag, and the tag is checked before any retry. Orrery recognises its own effects by that tag and by recorded ids, never by account. |

Record shapes are in `packages/core/src/model/feedback-triggers.ts`. Those include the event
envelope, batch, lane, binding, dispatch intent, effect intent and outcome, and the stable
`FEEDBACK_REASON_CODES`.

## Acceptance evidence

What CI proves, and where. All of it runs in the required `check` job of every pull request
(each test turns the flag on for itself), with no other switch. The cases that
publish need a host that binds verify inputs, and run only where one is offered: on a host
without it they are skipped, not passed on other evidence. `feedback-verify-inputs.yml` runs them
on Linux with bubblewrap, requires the host to be offered, and fails if any test is skipped.
Nothing needs a live GitHub, a credential or a person:
the provider is `FakeGitHub` (`@orrery/testing/fake-github`), the remote is a local bare
repository with real `git` (`@orrery/testing/bare-remote`), and the agent is scripted in process
as the Codex app-server driver's stand-in (its `command/exec` runs only on a step's per-run grant).

The end-to-end tests (`packages/cli/test/feedback-acceptance-1852.test.ts`) compose the shipped
components over one store directory, the way a daemon would
(`packages/cli/test/feedback-pipeline-fixture.ts`): the intake poller `serve` starts, then the
stages after it as `serve` composes them (`createFeedbackPipeline`: the batcher, the dispatcher
with in-process admission as the trigger principal on the production `AdmissionRetryModel`, the
recovery sweep and the publishing sweep), and the shipped `address-feedback` workflow in an owned
root worktree. The fixture injects only the fake provider's endpoint and push remote, the token
values, a skewed clock, the lane fence of each daemon, and observers at the named crash points.

| Case | What is asserted |
| --- | --- |
| Hold path, production evidence | A review is baselined around, then journaled `accepted`, sealed against the pull request's head, admitted once under the batch's idempotency key, run in an owned root worktree of that head, verified and committed as a provisional candidate. Publication reads the run's evidence through `triggerPublicationRuns` and holds the push with `verify-provisional`: the effect is `held`, the lane is `held` (Attention), the remote branch was never updated (counted from its reflog, not inferred), and exactly one tagged summary comment says why without claiming any verification. Further cycles add no run, push or comment. |
| Push path, production evidence | The composition gives verify the host's bound inputs (`systemFeedbackVerifyIsolation`, with the toolchain of the Node.js running the test), and nothing else marks the evidence: the verify step's own receipt is `input-bound` on its recorded inputs (no network, no prepare), and so is the candidate. The candidate is pushed once with the batch's head as its lease and parent, one comment mentions the reviewer, Orrery's own push and comment start nothing, a second review starts a second round on the new head, and an approval from the enrolled reviewer resets the round count with no run. |

The failure matrix (`packages/cli/test/feedback-failure-matrix-1852.test.ts`) runs on the same
composition. For a crash, a daemon process (`feedback-pipeline-child.ts`) is SIGKILLed at a named
point, so no `catch` or `finally` runs and no lease or lock is released; a daemon with a higher
fence then runs over the same store. After every crash three invariants are checked: every
accepted event is in a sealed batch or still pending in its lane; no batch has a second run; and
no effect is published twice (pushes counted from the remote's reflog, comments by their effect
tag). Each point also has its expected end state. The push-path points, and the protected-path,
loop and two-daemon cases below, publish, so they need bound verify inputs (see above); the hold
path runs everywhere:

| Crash point | End state after restart |
| --- | --- |
| After the payload, the journal record, the checkpoint, the batch, the dispatch intent, or the admission's answer | Published once (push path) |
| Inside admission, claim bound and material stored, or the run's execution policy reserved, no run yet | Published once: the dispatcher finds the claim unfinished and leaves the lane `uncertain`, and the recovery sweep reconciles it, which creates the reserved run |
| Inside admission, after the run was created and before its execution policy was published | Published once: admission reserved the policy before it created the run, so reconciling publishes exactly that reservation for the same run, then accepts it |
| After the candidate commit, mid-run | The run is interrupted: the lane is held `run-interrupted` without its batch, nothing is published |
| After the push intent, before or after the push, after its outcome | Pushed once, one comment |
| After the comment intent, before the comment | Pushed once, no comment: an open comment with nothing found is never posted again on its own, so it stays `uncertain` and the lane stays `publishing` |
| After the comment, after its outcome | Pushed once, one comment |
| Hold path: after the push intent | Never pushed, no comment: the open push is never sent on provisional evidence, so the lane stays `publishing` |
| Hold path: after the hold, the comment, or its outcome | Never pushed, one comment, the lane held `verify-provisional` |

Authority negatives, each with no run or no push: a stranger renamed to the enrolled reviewer's
login is dropped before the journal while the enrolled id is still accepted under its new login;
a fork's pull request is never scanned; a run that writes a protected path (`.github/**`) is held
`protected-path` even on input-bound evidence; a revoked trigger principal suspends the binding
(`principal-revoked`) at dispatch, and before intake it blocks the source
(`source-secret-unavailable`) with nothing journaled; a changed profile suspends the binding
(`profile-changed`). Loops: Orrery's own push and comment start nothing, a review that quotes the
tagged comment (tag included) is an ordinary review, and after three rounds the lane holds
`round-limit` with the new review kept until an approval resets the count. Two daemons on one
store: only the lease holder polls (the other stands by) or writes a lane, and a daemon that comes
back with a lower fence after a higher one wrote holds the lease and still seals, runs and
publishes nothing.

The composition uses the production checks for both of these (#2152): the source token is read
through `feedbackSecrets`, against the secret catalog (pinned to the fake GitHub) and the token
grant enrollment issues on the trigger principal, with only the value reader replaced so nothing
reads the environment; and the batcher's journal cursor moves through the poller
(`FeedbackIntakePoller.advanceCursor`), under its tenure and its journal fence. A credential without
the token grant reads no token, so its source is blocked with nothing journaled.

How the publish token reaches git is tested with a real git against a local smart-HTTP stand-in
(`git http-backend` behind a Basic-auth check, reached as `http:` on loopback in place of the
`https:` remote; `packages/engine/test/feedback-git-credential-1852.test.ts`): the push succeeds
with the token sent only as the answer to the remote's challenge, it is on no git process's argv
or environment and not in the outbox, a push held before it opens no secret, the helper answers
no other host, path or protocol and stores nothing, and an open push is read with the token but
not sent again on provisional evidence. `serve`'s side (`feedbackPublisherToken`: grant, pin and
remote) is in `packages/cli/test/feedback-publisher-token-1852.test.ts`. No test reaches GitHub or
uses a real token.

### Live trial

On 2026-12-22 one round ran against real GitHub, with the real Codex app-server, on a public scratch
repository and a disposable Linux host (receipts on #1852). One review from the enrolled reviewer
became one run; verify ran sealed and recorded `input-bound`; the commit was pushed with the batch's
head as its parent; and one summary comment was posted. The round before it was refused before any
edit, and the four problems the trial found are fixed (#2325 to #2328). It was one round on one
small repository, by hand: there is no recurring live check.

### Known gaps

- **The intake journal has a bound and no rotation** (#2256). A repository's log stops taking
  records at 16 MiB, and its scans then fail (the source reads `backoff`, and the daemon logs that
  the log is over its bound), so no new review is picked up. It grows with what happens, not with
  time: a record for each review and inline comment, and a checkpoint when a scan finds an open pull
  request opened, closed or at a new head. Protected feedback payloads are never removed either.
- **The audit log grows with polling.** Each token read is one record in the daemon's audit log, a
  request each, so a busy repository adds several megabytes a day.
- **A run created without a policy reservation** is still never driven, and its lane stays
  `uncertain` (`admission-uncertain`) until a person acts. Direct admission reserves the run's
  execution policy (`reserveAdmissionExecutionPolicy`) before it creates the run, and
  reconciling publishes only a policy reserved that way, never one written after the fact. A run
  that an Orrery from before the reservation (#2151) created and left without its policy, or one
  whose reservation names a different binding, has neither, so it fails closed.
- **An open effect after a crash keeps the lane occupied**: a comment intent with no comment
  found, and on the hold path a push intent, are never retried on their own. That is the design
  (no second publication), and it needs a person: the publishing sweep names it on the lane,
  which stays `publishing` with the reason (`effect-uncertain`, or why the push is blocked, such
  as `verify-provisional`), and Attention lists it. A person
  settles it with **Stop trying** in the app (`triggers.settleEffect`, below).

What the CI evidence is not: it does not exercise the real Codex app-server binary or GitHub's own
handling of the push lease and of conditional requests (only the live trial has), and it does not run the
`orrery serve` process itself: it runs the composition `serve` starts
(`packages/cli/test/feedback-pipeline-2152.test.ts` covers the flag, idling without an enrolled
repository, standing by, and the lane fence counter;
`packages/cli/test/feedback-sealed-verify-1852.test.ts` covers what `startFeedbackTriggers` gives
verify with sealed verify absent, offered and unavailable, the last two also on the system's
bubblewrap where it is offered).

## Operator visibility

Over the daemon (protocol 2.79 to 2.81):

| Method | Permission | What it answers |
| --- | --- | --- |
| `triggers.list` | `triggers.read` | Each binding: state and reason, source health (last complete scan, dropped and saturated counts), intake counts by state, and how many lanes are in each state. |
| `triggers.get` | `triggers.read` | One binding with its lanes. Each lane shows its most recent batches, the events in each by id, the dispatch receipt (operation, admission, run) and each effect with its outcome. |
| `triggers.changed` | `triggers.read` | A notification that a binding, its source, a lane or an effect changed. It carries ids only. |
| `intake.list` | `triggers.read` | One binding's intake observations in journal order, paged by `observationSeq`. Envelopes only: ids, actor, observed head, content digest, state and reason. |
| `intake.get` | `triggers.read` | One observation. With `payload: true` it also returns the feedback text, which needs `artifacts.read` as well, on the credential as it stands when the text is answered. The text is untrusted data. |
| `triggers.setEnabled` | `triggers.manage` | Pause a binding (intake and new admissions stop) or resume it, at the revision the caller read and on the same rules as `orrery triggers disable` and `enable`. A suspended binding is refused either way, so its suspension and remediation stay. With `cancel`, the runs its lanes held when it was paused are read once and exactly those are cancelled, and only if it is still paused at that revision; a later resume's runs are never touched. Not on a `--read-only` daemon. |
| `triggers.settleEffect` | `triggers.manage` | Stop a push or comment left open for a person (protocol 2.180), for the reason its lane showed; one that is not what its batch waits for any more is refused (`REVISION_STALE`) before anything is read or written. That one effect is read from GitHub once more, and never sent again even where a sweep now could, so one the read decides keeps that outcome. Otherwise, or when GitHub cannot be read, it is recorded `failed` with `settled-by-person`, never sent again, and its pull request can take new feedback. That does not say it never reached GitHub, and the summary comment claims neither. The comment is another effect and can be posted after a stopped push. The stop waits its turn behind a publishing cycle, and the caller must still hold `triggers.manage` then and after GitHub was read. Offered beside `triggers.setEnabled`; refused while another process runs the triggers. |

Both answers are bounded on the wire: each encodes to at most 256 KiB of JSON, whatever the
stores hold. `triggers.list` pages bindings by id (`cursor`, `limit`, `nextCursor`), and
`triggers.get` pages lanes by pull request number, highest first (`laneCursor`, `laneLimit`,
`nextLaneCursor`, `lanesTotal`), optionally only lanes in some states (`laneStates`). Every list
inside a view is capped by count and bytes, and what it leaves out is counted beside it:
`omittedReviewers`, `omittedProtectedBranches`, `olderBatches`, `omittedEvents` and
`omittedEffects`. Nothing is dropped without saying so.

A run that a trigger admitted carries `trigger` on its run summary (protocol 2.81): the binding,
repository, pull request and batch ids. It comes from the dispatch intent that recorded the run,
never from the run's variables or its principal's name.

The reads are answered from the stores and never write. They carry ids, logins for display,
object ids, digests, counts and reason codes. They never carry tokens, secret ids or command
lines, and only `intake.get` with `payload` carries reviewer text. A read moves no consumer
cursor. `triggers.read` and `triggers.manage` are workspace-wide grants. The owner preset gets
them only while the flag is on. They are stored apart from the other permissions
(`triggerPermissions`), so a release from before them grants neither.

`orrery serve` answers all six methods and sends `triggers.changed` with the flag on, where it runs
the pipeline (it may write its store and has an auth directory): `feedbackReads`
(`packages/cli/src/feedback-reads.ts`) reads the binding store, the lane, batch and intent
documents, the effect outbox and the intake journal, each whole and read-only, with the poller's
health from this process (`unknown` until it has polled) and a `lane` change for each lane a
pipeline cycle moved. The same reads answer `intake.list` and `intake.get`: the binding is read
before and after the journal, and an answer is given only when both are the same generation (tried
up to five times, then `REVISION_STALE`). Text comes from protected storage and is checked against
the observation's digest. `feedbackControl` (`packages/cli/src/feedback-control.ts`) answers
`triggers.setEnabled` on the same binding store `orrery triggers` writes. Its cancel acts as the
binding's trigger principal: the credential enrollment issued must still be good and the run must
have been started by it, and the engine's lease check applies as it does to `runs.cancel`. The
binding and its credential are read again right before each run is aborted or written, and before
each child of a parked run, so revoking or replacing the credential stops a cancel under way. A run
is answered as cancelled only once its own record says so. Any other is named with why:
`principal-revoked`, `run-not-owned`, `run-ended` (it ended without this cancel),
`run-leased-elsewhere`, `cancel-failed`, or `cancel-requested` when it was asked to stop and had not
within 5 seconds. The sweeps then hold a cancelled run's lane `run-interrupted`. Experimental, not a
certified guard: each read costs what the stores hold.

In the app, **Runs** has a **Triggers** view beside **Board** when the daemon lists `triggers.list`
and `triggers.get`. It shows each binding with its source, intake counts and lanes. Opening a
binding shows its lanes, recent batches with their dispatch receipt and each effect's outcome. A
batch's run opens in the run tree. **Pause** and **Resume** call `triggers.setEnabled` without
`cancel`, with the revision shown, and only on a daemon that lists it; a suspended binding offers
neither. While a run is running, the card also offers **Pause and cancel runs**, or **Cancel runs**
when the trigger is already paused. A cancelled run cannot be continued, so that asks on the card
first, then says how many runs were cancelled and why any was not. On a daemon that lists
`intake.list` and `intake.get`, an opened binding has **Show feedback**: the newest 50 reviews and
comments its source saw, what became of each, and one's text when asked for, as plain text. It is
read when opened and on **Read again**, and says what it left out. **Stop trying** stands beside a
push or comment left open for a person, on a daemon that lists `triggers.settleEffect`; it asks
first, then says what became of it. Each binding keeps its own call in flight and its own outcome. A
call whose reply never arrives is said as an outcome that could not be confirmed, and the view reads
again rather than trying the call again. A read the app gets no answer to is said as that binding's
or that section's failure, and the next notification reads again. The view reads when it is opened
and again on `triggers.changed`; it never polls. It follows the daemon's pages of bindings and says
when there are more than it read.

**Attention** has a **Feedback triggers** section when the daemon lists the reads. It lists each
suspended binding with what clears it, and each held or uncertain pull request, or one still
publishing with an effect left open, with its reason and, when the dispatch receipt names one, its
run. Which publishing lanes ask for a person is known only from their detail, so it follows a
binding's lane pages (up to five) and says when it read fewer than all of them. It is not counted in the waiting badge,
because a trigger blocks no run.

## Promotion

The flag left incubating for `experimental` after the failure matrix passed on the composition
`serve` runs and the live trial pushed. It does not go to `stable` until a route is certified
(#1026) and the known gaps above are settled.
