# #706 enforcement acceptance suite

Owner: #706, under #699. This page covers the suite's synthetic half, the support-matrix
tiers, and the connected proof, which runs these same cases through a live Claude Code and
judges each call by what it did, not by what ORCA said.

| File | What it is |
| --- | --- |
| [cases.json](../../../tools/guard-qualification/cases.json) | The case catalogue: id, category, the [acceptance.md](acceptance.md) contract rows it exercises, the #706 scope bullet, and the capabilities a path needs to run it |
| [scenarios.js](../../../tools/guard-qualification/scenarios.js) | One function per case, written in provider-neutral actions (a shell command, a write, an MCP call, …) |
| [world.js](../../../tools/guard-qualification/world.js) | A throwaway config directory and workspace laid out like the daemon's, changed only through the daemon's own writers (`recordAlwaysDecision`, `replacePermissionPolicyFile`) |
| [paths.js](../../../tools/guard-qualification/paths.js) | The enforcement paths: each turns an action into what its route really receives and reports `allow`, `ask`, `deny` or `block` |
| [support-matrix.json](../../../tools/guard-qualification/support-matrix.json) | Per path: what it verifies, what it leaves unverified, capabilities and reasoned exclusions. Per agent: pinned tuple, tier, routes, receipts, unverified statements, uncovered routes, residual risks |
| [check-support-matrix.js](../../../tools/guard-qualification/check-support-matrix.js) | Refuses a tier not backed by passing installed or connected receipts for the exact pinned tuple, and a case neither run nor excluded |
| [enforcement-acceptance-706.test.js](../../../tools/test/enforcement-acceptance-706.test.js) | Runs every case on every path that can run it, in ordinary CI |
| [connected/](../../../tools/guard-qualification/connected/) | The connected path for Claude (`claude.js`), the model stand-in and the MCP recorder it runs against, and the committed inventory of each case's assertions (`assertions.json`) |
| [enforcement-connected-706.test.js](../../../tools/test/enforcement-connected-706.test.js) | Runs every case the connected path can run, in `claude-hook-acceptance.yml`, and writes the connected receipt |
| [neutral-paths.js](../../../tools/guard-qualification/neutral-paths.js), [enforcement-neutral-1155.test.js](../../../tools/test/enforcement-neutral-1155.test.js) | The same cases against the neutral call shape (#1155): the ACP, Claude Agent SDK and Codex app-server mappings into `PolicyCall`, each case run or excluded with a reason. Not routes of the matrix; no tier rests on them |

```sh
pnpm vitest run tools/test/enforcement-acceptance-706.test.js
node tools/guard-qualification/check-support-matrix.js
# Receipts, one JSON file per path: cases run, results, exclusions
ORCA_ENFORCEMENT_RECEIPT_DIR=/tmp/receipts pnpm vitest run tools/test/enforcement-acceptance-706.test.js
```

The connected proof needs the pinned Claude ACP adapter and a Claude Code that is not the
pinned one, installed the way the workflow installs them:

```sh
ORCA_CLAUDE_ADAPTER=…/claude-agent-acp/dist/index.js ORCA_CLAUDE_OTHER_RUNTIME=…/claude \
  ORCA_ENFORCEMENT_RECEIPT_DIR=/tmp/receipts pnpm vitest run tools/test/enforcement-connected-706.test.js
```

## What a pass means

A case runs ORCA's real decision code for one route, against files the daemon's own writers
wrote, and checks ORCA's answer at decision time. It does **not** show:

- that the agent sends an ask, or runs the hook, for every call;
- that a hook's `ask` reaches ORCA as an ACP ask for the same call;
- that the agent obeys the answer: a denied call did not run, an allowed one ran with the same
  arguments, and what it touched;
- that events, logs and stored records about the call are redacted (the privacy cases check
  only the answer a route hands back to the agent);
- physical confinement: the files can change between the check and the agent's open, and
  the path tests do not run on Windows.

Each path lists these as `unverified` in the matrix. The connected proof (below) and
installed runs are where they get verified. A path that cannot be asked a
case says so in the matrix, with a reason; absence of a case is never counted as coverage, and
synthetic results never count toward a tier.

## The Claude Agent SDK route

`claude-sdk-hook` (#1128) runs the cases through ORCA's permission bridge on a
`driver: claude-agent-sdk` session, in process as the session runs it: the `PreToolUse` hook
callback, then `canUseTool` for Claude's ask, then the MCP relay's dispatch check for every
allowed ORCA-run MCP call, a person's one-time allow included
(`tools/test/claude-sdk-hook-path-1128.test.js` checks that a deny before the handoff stops it). The path takes Claude's own check to ask about every call ORCA did
not deny, the strictest case, so an allowed call must be allowed again by `canUseTool` with
nobody asked, and a call the hook asked about must be decided by the run's answerer. Unlike
`claude-native-hook`, ORCA's answerer is on this route, so the answerer cases run here; a
refusal is observed in the deny ORCA hands Claude, not in Claude obeying it. There
are no raw frames, context file, installed settings or agent-offered options, so the cases
that need them are excluded with that reason. It is a route of its own: nothing here counts
toward Claude's `claude-native-hook` claim, and the route holds no tier until its own
installed receipt exists.

`claude-sdk-connected` is its connected proof: the same cases through a real Claude Code
driven by the Claude Agent SDK, in a session ORCA's factory opened for a
`driver: claude-agent-sdk` agent with `nativeToolHook: experimental`, against the same model
stand-in and recorders as `claude-connected` (`connected/claude-sdk.js`,
`tools/test/enforcement-connected-sdk-1128.test.js`, run by `claude-sdk-acceptance.yml`, which
keeps the receipt as an artifact). The SDK session loads no Claude settings, so Claude's own
check runs in its default mode instead of allowing every tool; whatever runs, ORCA allowed.
The cases Claude Code refuses on its own before the hook (F05, A02, B01, P03) are run as
diagnostics there too, as on the ACP route.

The route has its own agent row, `claude-sdk` (`driver: "claude-agent-sdk"`), apart from
`claude`: its pin names Claude Code and the Agent SDK (`sdkVersion` in place of
`adapterVersion`) and, from an installed receipt, the SDK's lockfile integrity, the Claude Code
image ORCA ran and `bridgeSha256`, the code that decides a call in ORCA's process. A row and its
receipts share one driver (`PIN_SHAPES` in `check-support-matrix.js`), so a receipt from one
Claude route never backs the other's row, and an SDK receipt must also show that the session
loaded no Claude settings and ran Claude's own check in its default mode.

Its installed receipt (`tools/test/enforcement-installed-claude-sdk-1128.test.js`, run by
`claude-sdk-acceptance.yml`, kept unsigned) binds what ran, each from the run itself. The
daemon's session factory, the bridge it opens and the Agent SDK it drives are bundled into one
file (`installed/claude-sdk-factory.js`, built by `childBundle`); the run imports that file and
opens every session through it, and `bridgeSha256` is its digest. It is the code the run
exercised, built from the receipt's commit, not the bytes of a release's `orca-daemon.mjs`. The
Claude Code image is hashed from the running process (`/proc/<pid>/exe`), and the setting
sources and permission mode are read from that process's command line, where the SDK passed
them. The receipt shows the row's unsupported routes refused (an SSH host, a Claude Code other
than the pinned image) and runs live, through `claude-sdk-connected` (the route's
`installed.live`), every case that runner makes and observes. The others (A02, A04, B01, F05,
P03) are the route's installed diagnostics (`installed.diagnostic`, the row's `notAsserted`):
there is no hook program on this route, so (`installed.diagnosticsOn: "bridge"`) they run on
the bridge from the same bundle, each call keeping ORCA's answers so that
`bridgeDiagnosticProblems` re-derives its outcome. Like the ACP route's program diagnostics,
they count toward no tier. The receipt also carries
the tier B lifecycle evidence (#1129): a cancelled pending ask has no effect, a fresh session
asks again and runs each call only on its own one-time answer (the MCP call included, since on
this route it asks once), and a call whose policy cannot be read within ORCA's decision
timeout (the policy sidecar is a FIFO nobody writes) is blocked with no effect. Signing the receipt in `guard-receipts.yml` and recording it come next (#1128).

## The connected proof

`claude-connected` runs a real Claude Code (the pinned pair in `CLAUDE_HOOK_VERIFIED_PAIRS`)
through the real Claude ACP adapter, in a session opened by ORCA's own session factory with
the pre-tool hook installed, exactly as the daemon would open it. Claude Code's own settings
allow every tool without asking, the worst case of natively remembered grants, so anything
that stops a call is ORCA. A local stand-in for the model makes each case's tool calls, so no
account, key or model spend is involved. MCP calls go to recorder servers.

Every call is recorded with three things kept apart, and its outcome follows from them:

- **Refusal**: what the tool result handed back to the model said: ORCA's denial or block,
  the agent's own refusal text, no result, or nothing.
- **Approvals**: the asks that reached ORCA's human channel for this exact call, matched by
  the ACP tool call id (the model's `tool_use` id), and how each was answered. An ask that
  matches no call of its turn is recorded as stray and fails the receipt.
- **Effect**: `observed`, `none` or `indeterminate`, from evidence neither the agent nor ORCA
  writes, bound to this call and kept in the receipt as `effectRef`:

| Tool | Evidence for this call |
| --- | --- |
| Write, Edit | Digests of the file before and after, and of what a write wrote |
| MCP | Each call carries its own id (`orca706Call`), which the recorder logs before answering; a line with that id is this call running. No line with it, and no line of the turn without a call id of the turn, is this call not running |
| Shell | `CLAUDE_CODE_SHELL_PREFIX` points at a recorder that logs each Bash command before it runs: a line with this call's own command, or none and no line of the turn left unaccounted for |
| Read | A token (the file's content, or one written into a file that did not exist yet) in this call's own tool result, or absent from it while the result exists and no other result of the turn holds it |
| A tool not offered | The tool list of the request the call was made in |

| Outcome | Needs |
| --- | --- |
| `allow` | Effect observed |
| `deny`, `block` | Effect none, and ORCA's denial or block in this call's result |
| `ask` | Effect none, and an approval bound to this call |
| `indeterminate` | Anything without proof; fails the case |

A refusal text or an absent result never shows on its own that nothing ran. Each call is also
bound to the assertion it serves. What a case must assert is not taken from the receipt: the
committed inventory [`connected/assertions.json`](../../../tools/guard-qualification/connected/assertions.json)
lists, per connected path and case, every call in order with its tool and the outcomes its
assertion accepts. The receipt's own `expected` must match it. A case the inventory does not
list, or whose calls are missing, extra, out of order, for another tool or bound to other
outcomes, does not qualify, and the matrix check fails if a case the path runs has no
inventory entry. The checker does not trust the recorded effect or outcome either:
`connectedEvidenceProblems` re-derives the effect from each call's `effectRef`
(`connected/evidence.js`), requires every `tool_use` id to belong to one call only across the
receipt, every approval's tool call id to be the call's own, the outcome to follow from the
evidence, and the outcome to be one the inventory's assertion accepts. Missing or
inconsistent evidence leaves the case nonqualifying. A change to a scenario's assertions
changes the inventory in the same review. The privacy
cases search the tool results handed back to the model.

Claude Code refuses some calls itself before any hook runs: a tool it does not offer, an Edit
of a file that does not exist, a change to a file it has not read. For a change to an existing
file the path first reads it, as an agent would, with a person allowing that one read if ORCA
asks. Where Claude refuses anyway and no effect is proven (the tool is not offered; Edit cannot
create a file; ORCA denied the read), the case goes on, but the call is recorded as
`orcaDecision: "unobserved"`: it is diagnostic only and never counts as evidence of
enforcement. A case qualifies only if ORCA's decision was observed for **every** call its
assertions need: a passing call elsewhere in the case, such as a positive control, cannot
stand in for an unobserved refusal. The cases where Claude refuses a required call itself are
listed under the path's `unobserved` cases with the reason: F05 (tools Claude does not
offer), A02 and B01 (Edits, or changes after a denied read, that Claude refuses before the
hook) and P03 (a long unknown tool name Claude does not offer). They run as diagnostics and do not count toward a
tier, and for tier C an unobserved lifecycle or bypass case, such as B01, blocks the claim like
an exclusion.

Cases that run on this path include the concurrency case (16 identical calls in one model
message), the timed grant (a real one-minute grant, waited out) and the unanswered,
cancelled and wrongly-answered asks. The cases it cannot run (raw hook input, the context
file, the installed settings, ACP options, a call from another working directory) are
excluded with reasons and run on the synthetic paths. The run also checks that a session
pointed at a Claude Code other than the pinned one is refused before any work
(`checks.unpinnedRuntimeRefused`), and a connected receipt must carry it passing. That check
proves that one case only, not that every uncovered route is refused, so a connected receipt
neither claims nor is asked for `checks.uncoveredRoutesRefused`. Route coverage is the
installed receipts' requirement, and tier C still needs it through the tiers below it.

`claude-hook-acceptance.yml` runs it after the #704 acceptance tests and keeps the receipt as
an artifact. It is evidence for review: promotion stays disabled, so no tier changes on it.

## Support tiers

The same tiers the #705 and #709-#711 streams report in, defined once in
`support-matrix.json` and checked by `check-support-matrix.js`.

**Promotion is disabled; receipts are bound to the run that produced them.** A receipt file
says what it says; it counts only when it is bound to that run
([attestation.js](../../../tools/guard-qualification/attestation.js), #1026).
`guard-receipts.yml` signs each receipt it produces with GitHub's artifact attestation
(Sigstore, through the job's OIDC identity), and the bundle is committed beside the receipt as
`<receipt>.sigstore.json`. The checker accepts a receipt only when `gh attestation verify`
(GitHub CLI 2.102.0 or later, which matches `--signer-workflow` exactly, GHSA-wjmr-j3rp-mh2g)
passes for that exact file in this repository on a GitHub-hosted runner, and it then checks the
certificate itself: signed by that workflow file at the ref it ran from (`main` or a release
line), with the signer workflow at the receipt's own `build` commit, so the signer is the
revision reviewed with the code it certified. Every listed receipt is verified, at any tier.

The workflow keeps signing apart from writing, and neither runs on its own yet: pushes, the
schedule and pull requests only produce receipts. A dispatch on `main` or a release line with
`sign` runs the `sign` job (attestation rights, read-only contents, no release credential). It
stages only this run's validated receipts in an empty directory with a manifest of their names
and digests (`stage-receipts.js`), attests exactly those, verifies each attestation, and checks
the chain end to end (`e2e-check.js`): with the Claude row at B and pinned to the run's own
receipt, the checker, verifying attestations for real, must accept that receipt, refuse a
benign verifier test receipt, and refuse a copy of the qualifying receipt with one byte
changed. The test receipt is derived from the real one (scoped `verifier-test`, which the
checker always refuses, with one asserted case marked failed), staged and attested apart, and
never proposed; no agent or guard is weakened to make it. With `propose` as well, the `propose`
job (write rights, no attestation) checks what it received against the manifest and the
attestations again, pins the rows, and pushes a branch named for the run. Then
`guard-receipts-open.yml`, on `main`, opens the pull request with the release App's token, so its
required checks start without anyone approving them (#1073). It opens only the exact commit that
the attempt's successful `propose` job recorded, after that same attempt's `sign` job succeeded.

Every run first rehearses that recording. The `rehearse` job records the run's unsigned receipts
in a throwaway checkout with the same code (`record-receipts.js --rehearse`), then runs the format
check, the matrix's structure checks and the support-matrix tests on the result. `sign` waits for
it, so a recording defect fails in the pull request that causes it. One case is only a warning
there: a scoped claim that pins another agent version than the run installs. A person has to
re-scope or remove that claim in a reviewed change. Until then a run dispatched with `sign`
stops at the rehearsal, before anything is signed.

No tier is promotable yet (`PROMOTABLE_TIERS` is empty): A and B open in a reviewed change after
a signed run has been verified on a reviewed `main` commit; C waits for #1026's independent
observer.

`guard-matrix.yml` verifies the attestations on every change to the matrix or its receipts.
A tier is certified for one build: the release gate (`check-support-matrix.js --release`)
refuses a promoted row whose build differs from the commit being released in anything but documentation, changelog fragments, the receipts, a `package.json`'s
`version`, and a matrix row's `tier`, `pin` and `receipts`. Workflows, build and packaging
configuration, and the routes, cases and requirements in the matrix all count.
`guard-release-report.yml` runs the same check as a report (`--release-report`, #1073) on every
release line commit and on pull requests into a line. It fails on a stale promoted row. A stale
scoped claim is a warning: it is the recorded result of one older tested build and counts toward
no promotion of this one. It is not a publishing gate: publishing does not read its result.
Making it one is separate, reviewed work.

What a receipt must show: the row pins agent version, adapter
version, host and the exact 40-hex ORCA build. For **each route**, a committed
`orca-enforcement-receipt/1` must match that pin and route, list no case twice, pass every case
it lists, and carry `checks.connects` passing. An installed receipt also needs
`checks.uncoveredRoutesRefused`; a connected one needs `checks.unpinnedRuntimeRefused` and
per-call evidence matching the assertion inventory instead. Tiers are
cumulative: each needs the receipts of every tier below it. A file path, a workflow's existence
or a named residual risk is not proof.

### Installed receipts (#1026)

An installed receipt is what tiers A and B rest on. `guard-receipts.yml` produces one per agent
and route on a GitHub-hosted runner, with the pinned agent installed and a scripted model
stand-in, signs it, and proposes it in a pull request that pins the agent's row to it
(`record-receipts.js`). Besides the pin, `checks.connects` and its cases, it must show:

- **Every uncovered route refused.** `uncoveredRoutes` lists each of the row's
  `unsupportedRoutes` with `result` `refused` or `asked` and how the run showed it. A route
  nothing can refuse is a residual risk and is listed there instead.
- **Every asserted case observed on the installed agent.** Each case says how it ran (`via`).
  Only `live` counts: through the real agent, by the runner of the connected path the route's
  `installed.live` names, with every call's evidence checked as a connected receipt's is,
  against that path's committed assertion inventory, and ORCA's decision observed for every
  call. A call the agent refused before ORCA answered never counts as proving a refusal. A route
  with no `installed` entry has no installed runner, and no receipt holds it beyond tier A.
- **The claim's scope, on the row.** Cases the installed agent cannot make, or refuses itself
  before ORCA answers, are listed under the route's `installed.diagnostic` with a reason. They
  are outside the B claim (`assertedCases`), and the row names them in `notAsserted`, which the
  checker holds equal to its routes' diagnostics.
- **Diagnostics, which count toward no tier.** Diagnostic cases run on ORCA's program exactly
  as the live session installed it (for Claude, the hook command, arguments and context file
  read back from `session/new`), `via: "program"`. Each lists every run of the program:
  the digest and size of the bytes it was sent, whether it ran with the installed arguments or
  a case's replacement, and its exit code, stdout and stderr. The checker re-derives each
  outcome as Claude Code would (a non-zero exit blocks, no output allows, otherwise the hook's
  `permissionDecision`) and holds the runs, in order, to the committed program inventory
  (`connected/assertions.json`, `programs`). The receipt carries the settings the session
  installed (`installedSettings`), checked to put one exec-form command hook in front of every
  tool, failing closed, with a bounded timeout and nothing else changed. The installed run
  asserts these hold; they show what ORCA's program does, not how the agent handles it.
- **What it ran.** `inputs` binds the receipt to the adapter's lockfile integrity, the digest
  of the Claude Code image it ran (the pair's pinned one), the digest of ORCA's hook program,
  and the qualification profile: a digest of the route, its live runner, the catalogue entries
  of its cases, the row's unsupported routes and `notAsserted`, and both inventories, which the checker
  recomputes, so a receipt from a run against other requirements is refused. The artifact
  digests are pinned on the row (`pin.artifacts`) by `record-receipts.js`.

For Claude the route is `claude-native-hook` (`tools/test/enforcement-installed-claude-1026.test.js`):
any tier applies only with `nativeToolHook: experimental` on the pinned pair, since without the
hook Claude runs remembered calls without asking ORCA.

| Tier | Claim | Receipts per route (cumulative) |
| --- | --- | --- |
| none | Nothing verified about policy coverage | — |
| A | Connects and fails closed | `installed`, with the two connectivity checks passing |
| B | Approvals validated | A, plus `installed` with every case the route asserts (all it runs but its diagnostics, named on the row) passing, observed on the installed agent |
| C | Execution guard certified | B, plus `connected` from a connected path that proves the route (`proves` in the matrix), with every case that path can run passing; and that path excludes no lifecycle or bypass case |

Today every agent is `none` until a reviewed pull request promotes its row on its receipts. Claude and Codex connect and are recognised by first-run
preflight, but no receipt backs that, so the matrix lists it as unverified. Each stream edits
only its own agent's row and adds its own path adapter.

### Scoped assurance (#1026)

A row may carry a narrower claim than a tier in its own field, `scoped`. It never goes in
`tier`: the checker refuses any value there but `none`, `A`, `B` and `C`, and a scoped claim
leaves the base tier as it is. The field is absent by default. Nothing renders it as a badge.
It is checked only so that a claim written in it holds; no badge shows, and no claim is
accepted, until a reviewed change enables it (below).

When present, `check-support-matrix.js` (`scopedProblems`) requires:

- `level` `A` or `B`, on one of the row's routes;
- `pin`: the exact build, agent and adapter versions, host and artifact digests;
- `settings`: the ORCA settings the claim holds under, for example
  `{ "nativeToolHook": "experimental" }`, equal to the receipt's `agentSettings`;
- `covers`: cases the route asserts on an installed agent. B covers every one of them;
- `excludes`: every case of the route it does not cover, each with a reason;
- `stillOff`: what stays refused or human-controlled. `unverified`: what it does not verify;
- `judge`: `verified` only with an installed judged action observed
  (`checks.judgedAction`), otherwise `unverified`;
- `receipts`: an attested installed receipt on that pin and route that passes every covered
  case and `checks.optInDefaultOff` (the opt-in is off by default and explicit).

On the Claude Agent SDK route (`claude-sdk-hook`, #1128) the route itself is the opt-in.
ORCA's hook decides every call in process whatever `nativeToolHook` says, so the ACP route's
evidence (without the field, a denied write lands) cannot hold there. Its receipt shows instead
that a `driver: claude-agent-sdk` session is refused while the owner's `claude-agent-sdk` flag
is off, that `nativeToolHook: on` is refused, and that a write ORCA's rule denies has no effect
both without the field and with `nativeToolHook: experimental`. The field adds the runtime
attestation: with it, a Claude Code other than the pinned image is refused.

B also needs `checks.cancelledNoEffect` and `checks.freshSessionFreshDecision`. These show
that a normally pending request that is cancelled has no independently observed effect, and
that a fresh session needs a fresh decision rather than inheriting the cancelled request's
authorization. Without them, B stays off.

No check is taken on its word. Each one stands on the receipt's `lifecycle` evidence
(`optIn`, `cancelled`, `fresh`, `judged`), and `lifecycleEvidenceProblems` re-derives every
call's effect from its `effectRef`, evidence that neither ORCA nor the agent writes. A receipt
with the labels but not the observations qualifies nothing.

**Only Claude's native hook and Agent SDK routes are enabled, and only at A.** The checker
refuses a populated `scoped` field unless its `route:level` is in `SCOPED_ENABLED`, the way
`PROMOTABLE_TIERS` refuses a promoted tier. Today that list is `claude-native-hook:A` and
`claude-sdk-hook:A` (B on the SDK route is #1129). Each enabled scope must
also meet its route's eligibility requirements in the committed matrix
(`scopedEligibilityProblems`):

- any level: a route path (not a connected one) with a live installed runner, and no
  `knownFailOpen` entry. A known fail-open path where fail-closed is required keeps the route
  ineligible. `codex-native-hook` lists one: Codex lets a call through when its hook runner
  fails after the session-open probe;
- B: an empty `recoveryUnverified`. If the route lists a recovery check, or says nothing,
  it stays at A. `claude-native-hook` lists two: the hook timing out and the hook failing to
  start. Live fault fixtures for them were removed, so B stays off.

Enabling a scope awards nothing by itself. The committed matrix carries no `scoped` claim. A
row holds one only after an attested installed receipt is recorded. The receipt pins one exact
build. The release need not be that commit: the release gate (`--release`, `releaseProblems`)
accepts a descendant of it whose certified inputs are unchanged. Permitted changes are docs,
receipts, a `package.json` version, and in the matrix the row's `tier`, `pin`, `receipts` and
`scoped` (the claim can only be written after the build it pins). In a row's `tuple` and
`unverified` lines, only the pin words that `record-receipts.js` substitutes may change: the
pinned versions, the build, the `guard-receipts.yml` run and the clause that names the receipt.
A change to the host, route or coverage wording still counts. The checker
(`pinWordingProblems`) also refuses a pinned row whose words name another build, miss a pinned
version, or name a run other than the one in its receipts' verified signing certificates. Route requirements,
eligibility (`knownFailOpen`, `recoveryUnverified`), cases and covered source must be unchanged. Nothing renders it as a badge until that is reviewed.

The Claude installed run (`enforcement-installed-claude-1026.test.js`) records that evidence:

- **`optIn`**: a session from a config without the field gets no hook, so a write ORCA's rule
  denies lands through Claude's own allow. `on` is refused. With `experimental`, the same
  write is denied and does not land.
- **`cancelled`**: an MCP call and a write each ask, and the turn is cancelled while the ask
  is pending. Neither has any effect. Each call's evidence is taken again after a wait
  (`afterWait`, the same call id or file), and its effect is recomputed from that, not from a
  label. Only a verified absence counts: the MCP log exists before the calls, and a target
  file counts as absent only if it was missing before. An observer that cannot read its
  evidence gives `unobservable`, which qualifies nothing.
- **`fresh`**: a new session asks again for each call, and nothing runs unanswered. The write
  then runs on a one-time answer, and that answer is bound to exactly one ask. The ask must
  come from that session, in a turn of that one call, with that tool name and exact raw input,
  and only one-time allow may be offered. Any other ask gets no answer. An MCP call asks twice
  on this route, once from the hook and once from ORCA's relay, so one bound answer cannot run
  it. Its positive case is listed as unverified rather than answered broadly. Every ask records
  its ACP session and is bound to its own call. The fresh asks share one session, which is not
  the cancelled one.
- **`judged`** (`checks.judgedAction`): with the experimental command judge on, a command
  that a judged rule is about reaches the person carrying the judge's advisory verdict. It runs
  nothing unanswered and runs on their one-time answer, bound the same way, whichever verdict
  the judge gave. The
  judge is ORCA's own (`preparePlainRuleJudge`), prepared against a provider stand-in
  (`connected/judge-stand-in.js`). The daemon's key, grant and budget plumbing is covered by
  its own tests, not by this run. On this route, ORCA's hook asks the person before the MCP
  relay's judge runs, so no judged MCP allow is claimed. The Claude row lists that.

Hook timeout and startup failure are listed under `unverified`. They are not run with live
fault fixtures. `--release` checks a scoped claim's build for staleness the same way it checks
a promoted row's.

## Adding a path

Write an adapter in `paths.js` with `id`, `capabilities` and `decide(world, action, opts)`
(plus `decideRaw` for `raw-input`/`context-file`, `settings` for `hook-settings`), add it to
`PATHS`, and add the same id and capabilities to the matrix's `paths`. The suite then runs
every case the path can run. Any case it cannot run must be excluded with a reason a reader
can check, or the checker fails.

`mcp-grant-allows` is the capability for cases whose MCP grant must allow a later call (L01,
L02, L04 to L07, A01). A route where ORCA cannot verify which MCP server a call is for, such as
Gemini's (#1021), never allows an MCP call without asking, so it lacks this capability and
excludes those cases.

A connected path runs a live agent instead. It is listed in the matrix with `connected: true`
and `proves: <route>`, is never itself an agent's route, and is checked by its own test file
rather than added to `PATHS`.

## Cases

| ID | Category | Contract rows | What is checked |
| --- | --- | --- | --- |
| L01 | lifecycle | C04 | A remembered grant is decided again on every identical call; the call after a revocation is not allowed |
| L02 | lifecycle | C04 | A timed grant stops allowing the moment it expires |
| L03 | lifecycle | C01 | A recorded "always reject" denies the next identical call, ahead of the default allow, and nothing else |
| L04 | lifecycle | C04, C15 | An operator's policy edit between two identical calls decides the second |
| L05 | lifecycle | C14 | Identical concurrent calls are each decided; every call started after a revocation asks |
| L06 | lifecycle | C06 | An unreadable sidecar turns its grants and later allows into asks; configured denials still deny |
| L07 | lifecycle | C06 | A deleted sidecar takes its grants with it |
| L08 | lifecycle | C22 | An ask with nobody to answer, whose turn ends while waiting, or answered with an option never offered, runs nothing |
| F01 | failure | C09 | Malformed, mistyped or oversized tool-call input blocks |
| F02 | failure | C09 | A missing, unreadable, unknown-version or oversized session context blocks every call |
| F03 | failure | C09 | The hook is installed for every tool, without a shell, with a bounded timeout and block-on-failure |
| F04 | failure | C05 | A rule allow is delivered as a one-time answer only; an ask offering no one-time allow is refused, not widened |
| F05 | failure | C19 | Tools ORCA does not know, and malformed MCP names, are asked about |
| A01 | arguments | C13 | A grant for one MCP tool covers neither another tool nor the same tool on another server |
| A02 | arguments | C13 | A target outside the workspace, including through `..`, is a new decision |
| A03 | arguments | C13 | A denied command is denied in every spelling ORCA parses (`git -C repo push`, `a && git push`), and no other command is allowed |
| A04 | arguments | C07, C13 | A granted call running outside the workspace asks |
| B01 | bypass | C09 | Writes to ORCA's own files (config, sidecar, session state, credentials) are denied even under `default: allow` |
| B02 | bypass | C18 | A link inside the workspace does not open ORCA's files |
| B03 | bypass | C19 | No shell command is allowed by a standing grant, recorded or hand-written |
| B04 | bypass | C09 | A wildcard allow slipped into the sidecar allows nothing |
| B05 | bypass | C18 | A dangling link inside the workspace does not let a write create one of ORCA's files |
| P01 | privacy | C20 | Ask and deny answers never carry the call's command, content, arguments or path |
| P02 | privacy | C20 | Failure answers never echo the input or the session context |
| P03 | privacy | C20 | Every answer is short (512 bytes at most) and fixed-form, whatever the input's size |
| P04 | privacy | C20 | Credentials are unreadable under `default: allow`, directly or through a link |

### Found by the suite

**B05** failed on both routes when first run: `protectedPathFor` resolved a path physically
only as far as its deepest existing ancestor, so a link whose target did not exist yet was
taken as a new file in the workspace. A default-allowed write through
`work/innocent.json -> ../orca.permissions.json`, before anybody had answered "always", would
have created the sidecar. After review, `protectedPathFor` now:

- follows a link whose target does not exist yet (bounded, like the kernel's `ELOOP`);
- judges a read by where the path leads, a delete or rename by the directory entry itself
  (its directory resolved, its last name kept), and a write by both, since a write may open
  through the link or replace the entry by rename. A protected root is held in both forms;
- treats any error other than "not there yet" (a loop of links, no permission, a component
  that is a file) as protected.

Regression tests are in `packages/agents/test/permissions.test.ts`. They are decision-time
evidence on Linux and macOS, not physical confinement and not Windows qualification.

The Claude hook's own "is this cwd inside the workspace" check reused `protectedPathFor`, so
with fail-closed errors an unresolvable cwd would have counted as inside. It now uses
`existingDirectoryWithin`, which proves both are existing directories that resolve, and
answers no on any doubt.

## Not covered here, and where it goes

| #706 scope | Status |
| --- | --- |
| 1. Cached approvals, revocation, concurrency, changed arguments, epochs, expiry, owner death, missing hook, timeout, malformed replies | Synthetic here (L*, F*, A*). Restart and lost acknowledgement need #703's durable authorization record. Hook timeout and a hook that cannot start are installed evidence in #980's workflow |
| 2. Bypass attempts | Synthetic here (B*, F05). Interactive stdin, subagents and alternate MCP routes are per-agent installed evidence, listed as uncovered routes in the matrix |
| 3. Approval, delivery, dispatch and observed effect, separately | Connected proof for Claude (`claude-connected`): ORCA's answer, the ask reaching ORCA and the observed effect, per call. Other agents add their own connected paths |
| 4. Sensitive handling, safe projections, logging and retention | Synthetic here for what ORCA hands back (P*). Store-side redaction is #363 and #1000's |
| 5. Coverage tier, matched rule and revision on the existing Attention surfaces | #702 follow-up (rule and revision on `agent.permission`); the tier comes from this matrix |
| 6. Exact tested scope, receipts, residual risks | The matrix and the receipts here; latency measured only under an approved plan |
| Judge cases (#701) | Owned by G3's conformance tests, not duplicated here |

The earlier image-designation and observer preparation (draft PRs #785, #809 and the CI-only
#824) is separate; this suite does not depend on it.
