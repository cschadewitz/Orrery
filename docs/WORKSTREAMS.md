# Workstreams

A **workstream** is a large feature with no target release: it must not wait for the release
before it, and must not disrupt that release either. Each one has a tracking issue, one
`ship-group:` label, one owner thread, and one way of landing, chosen when the tracking issue
is opened. The plan this follows is #1239.

Releases themselves never hold `main`: every release of `X.Y`, its candidates included, is cut
from `release/X.Y` (docs/RELEASING.md, "Release lines"), so `main` keeps taking workstream
merges throughout an RC.

## Choosing how it lands

| | Incubating flag on `main` (default) | Feature branch (exception) |
| --- | --- | --- |
| When | Anything that can ship as dead code | An outside sign-off gates even dark code, or a store or protocol break that cannot be hidden |
| Where work merges | `main`, small pull requests | `feature/<name>`, small pull requests |
| Keeping current | Nothing to do | Feature sync, nightly |
| Changelog | `changelog.d/incubating/<flag>/` | `changelog.d/` on the branch |
| Milestone | Set on merge to the minor it rides in, `release:none` | The landing pull request takes its release's milestone |
| Turning it on | A promotion pull request | Landing the branch |

Pick the mode when the tracking issue is opened and say which in its body.

## Incubating flags (the default)

Unfinished work lands on `main` in small reviewed pull requests behind a flag in the registry,
`packages/core/src/features.ts`. It ships as dead code in whatever release comes next and
cannot disturb it; a short promotion pull request turns it on in the release that wants it.

- **Register the flag** with the workstream's first pull request: kebab-case `name`, `stage:
  "incubating"`, the tracking `issue`, and a one-line `summary`. Check it with
  `featureEnabled("<name>")`; an unknown name throws, so a typo fails loudly.
- **Stages.** `incubating` is off by default; only a developer or a test turns it on, with
  `ORRERY_INCUBATING=<name>` (or `all`), never from app configuration. That is a default, not an
  access control: whoever sets a process's environment can reach it. `experimental` is off
  unless the owner opts in with `experimental: { <name>: true }` in `orrery.config.yaml` (the
  caller passes `experimentalOptIns(config)`) or `ORRERY_EXPERIMENTAL` names it (by name only;
  `all` there turns nothing on). A flag whose risk the owner must accept knowingly carries a
  `warning`: the app's Settings review shows it and asks for acceptance before saving a change
  that turns the flag on, and the daemon logs it while the flag is on.
  `stable` is on, and its checks are removed in the next minor. Its registry entry stays: a
  configuration that still opts in under `experimental:` must keep loading, and an unknown name
  there is refused.
- **Both paths are tested.** CI's normal run covers the flag off. **Incubating**
  (`incubating.yml`) runs the tests again with `ORRERY_INCUBATING=all` whenever the registry holds
  a flag, so the half-built path cannot rot.
- **Changelog.** Fragments go in `changelog.d/incubating/<flag>/`, named as usual. Release
  prepare reads only the top of `changelog.d/`, so they stay out of every release until the
  promotion pull request runs `node tools/release.js promote <flag>`, which moves them into
  `changelog.d/` to ship with it.
- **Milestone and labels.** Dark pull requests take `release:none`. **Milestone on merge**
  (`milestone-on-merge.yml`) gives any pull request merged into `main` without a milestone the
  release it actually rides in: the earliest open minor (`X.Y.0`) whose `release/X.Y` line is
  not cut yet, since a cut line no longer takes `main`'s merges. When that cannot be
  established it sets nothing, and a milestone someone set is never changed. The milestone is a
  planning assignment from the refs at merge time, not proof that the change is in a release
  artifact.
- **Promotion.** One pull request moves the flag to `experimental` or `stable`, runs `promote`,
  carries the release bump label, and takes the milestone of the release that turns it on.

## When a feature is stable

A flag moves from `experimental` to `stable` when all of these hold (#2448). The tracking issue
lists each one with its evidence, and says what the stable version does not cover.

1. **It has worked for real.** The whole flow ran on every platform it claims, from a signed
   release, and the run is recorded.
2. **CI runs the real thing.** A stand-in does not count for the software the feature depends on,
   and a scheduled run tries that software's new releases.
3. **Failures are handled.** Each expected failure is refused safely and says what to do next.
4. **No open bug breaks the main flow.**
5. **We can keep its shape.** Its configuration keys and protocol methods are ones we will stay
   compatible with, and upgrading and going back are both safe.
6. **It needs no YAML.** A person can do all of it from the app.
7. **Its security notes were reviewed** against the code that ships.
8. **The user guide covers it** as an ordinary feature, with its limits.
9. **It has had time.** At least one minor release carried it as experimental, with no breaking
   change since.

A part that cannot meet these yet gets a flag of its own instead of holding back the rest.

## Nobody has to watch

**Workstream report** (`workstream-report.yml`) runs weekly and edits one issue labelled
`workstream-report`: feature branches with no commit for 14 days, incubating flags whose
tracking issue was quiet for 30 days, and open `sync-conflict` issues. Quiet work shows up
there instead of being remembered.

## Feature branches (`feature/<name>`)

A long-lived branch is the exception, for work that cannot ship dark: an outside sign-off gates
even dark code, or the change breaks the store format or protocol and cannot be hidden.

- **Pull requests only.** Work reaches `feature/<name>` through reviewed pull requests, as on
  `main`. The `feature/*` ruleset requires a pull request and the `check (node 24)` check from
  GitHub Actions with the strict policy (the head must be up to date with the feature branch),
  and blocks force pushes and deletion.
- **CI.** `ci.yml` runs on pushes to `feature/**` and on pull requests into it. Its runner
  choice is the same as for `main`: same-repository branches and pull requests may use the
  self-hosted runners, since only collaborators with write access can push a `feature/*` or
  `feature-sync/*` branch, and a pull request from a fork gets GitHub-hosted runners whatever
  its base (docs/ci-runners.md).
- **Kept current, unattended.** **Feature sync** (`feature-sync.yml`, `tools/feature-sync.sh`)
  runs nightly and on dispatch, not on every push to `main`: that re-pushed the sync branches and
  cancelled their in-flight CI runs. A `feature/*` branch whose head is already on `main` has landed and is skipped (the run summary says to retire it, and the bot closes its
  own open sync pull request and conflict issue for it). For each other branch that does not
  already contain `main`, it merges `main` into `feature-sync/<name>`, keeps one pull request
  open into the feature branch, and merges it with a merge commit only when its head is exactly
  the bot's clean merge of the current feature head and `main`, or the `main` commit it was built
  from if `main` has moved on since (same repository, opened by the
  bot, parents and tree checked) and the `check (node 24)` job of a `ci.yml` run for that pull
  request at that exact head succeeded. Unrelated green checks, a missing, queued, skipped or
  neutral `check (node 24)`, or any failed check do not count. A current head that is not that
  merge gets a comment and the `sync-conflict` label and is never merged.
  A conflict opens no pull request: one issue per branch, `Sync conflict: feature/<name>` with
  the `sync-conflict` label, lists the files for the workstream's owner, and the next clean sync
  closes it.
- **Unattended merging needs the ruleset.** The workflow merges only when the repository
  variable `FEATURE_SYNC_AUTO_MERGE` is `true` and, read before every merge, one active ruleset
  on the feature branch requires a pull request and `check (node 24)` from GitHub Actions
  (app 15368) under the strict policy, and no credential that merges can bypass it. GitHub
  shows the bypass list only to a token that can administer rulesets. When the list is visible
  it must be empty. When GitHub hides it (the release App's case), GitHub's own answer for the
  merging token, `current_user_can_bypass`, must be exactly `never`; the sync then knows it
  cannot bypass the rules itself, but does not verify other actors, so keep the ruleset's
  bypass list empty by hand. A missing or malformed answer counts as unverified and the sync
  pull request waits for a person. The run log names which of these held. Right before merging it also
  reads the feature branch again and skips the merge if it moved since the check; between that
  read and the merge, the strict, unbypassable rule is what makes GitHub refuse a merge onto a
  moved branch. With the strict policy off the sync pull request passes CI but is left for a
  person to merge. Set the variable only after that ruleset exists.
- **Landing.** One pull request from `feature/<name>` into `main` when the gate opens. Its
  changelog fragments live in `changelog.d/` on the branch and arrive with it; the landing pull
  request takes the target release's milestone.

The first two feature branches, `feature/claude-agent-sdk` (gate #1132, tracking #1153) and
`feature/codex-app-server` (gate #1168, tracking #1189), landed on `main` for 0.9.0 behind the
experimental `claude-agent-sdk` and `codex-app-server` flags; their old branches are kept as
`feature-old/*`, outside the sync. List the current ones with
`git ls-remote --heads origin 'feature/*'`.
