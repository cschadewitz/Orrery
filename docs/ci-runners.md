# CI runner selection

The `runtime` job (`runtime tests (node 24)`) in [`ci.yml`](../.github/workflows/ci.yml) runs on one of Tyler's
self-hosted runners (label `tyler`) when one is idle and on a GitHub-hosted `ubuntu-24.04` runner
otherwise. This page covers how that choice is made, how to override it, and what
the self-hosted runners can and cannot reach.

## How the runner is picked

The `pick runner` job (`runs-on: ubuntu-slim`) fetches the runner host's health
endpoint, whose URL is the repository secret `CI_RUNNER_HEALTH_URL` (a secret so that
logs mask it; fork and Dependabot runs get no secrets and so use hosted runners), and reads the
idle runner count (`{"Orrery": <idle runners>}`) from it. With the secret unset, the picker
selects GitHub-hosted runners.

| Picker result | `runtime` runs on | Vitest workers | pnpm cache |
| --- | --- | --- | --- |
| at least one runner is idle | `[self-hosted, linux, x64, tyler]` | 20 | none (see below) |
| none is, or any failure | `ubuntu-24.04` | 2, in each of the 4 `test` jobs too | `setup-node` `cache: pnpm` |

### Shards on hosted runners

On the self-hosted runners `runtime` runs the whole suite with 20 workers. A GitHub-hosted runner
has room for two, so there the picker reports four shards and the suite leaves `runtime`:

- `test (shard N/4)`: four jobs, each running `vitest --shard=N/4` with two workers. Each uploads a
  blob report with its results and raw coverage.
- `merged coverage (node 24)`: merges the four reports (`vitest --merge-reports --coverage`), applies
  the coverage thresholds to the whole suite and writes the coverage summary. It fails if a report is
  missing, and is skipped if a shard failed, which fails `check (node 24)`.

A shard cannot meet the thresholds alone, so `vitest.config.ts` leaves them out when
`VITEST_SHARD_REPORT` is set, and only the shard step sets it. The reports hold absolute paths, so the
shards and the merge must use the same image. Re-running a failed shard replaces its own report only.

### The suite's receipt

Four green shards don't show by themselves that every test file ran. `tools/ci-suite.js` does:

1. Each shard that passed leaves, beside its blob, a receipt with its number, run, attempt, commit, Node
   and Vitest versions, the blob's digest, and every file it ran with the counts of its tests.
2. Before the merge, the receipts must be shards 1 to 4 of this run and commit, each with its own blob,
   no file in two of them, and together exactly the files `vitest list` finds. A re-run shard has a later
   attempt than the others; a shard that failed leaves nothing to merge.
3. After it, the merged report must give each file the same counts, and the coverage of the whole suite,
   the renderer and the app's Node half must each reach thresholds that are really set. Vitest enforces
   the thresholds; this only keeps the receipt from claiming one that was missing.

The result is the artifact `suite-receipt`, kept for 7 days: files, counts (skipped and todo too), and coverage
and thresholds by scope. It holds no test name or output. A whole run on a self-hosted runner writes the
same. The blobs stay for a day and are written by `tools/ci-blob-reporter.js`, which leaves out what the
tests printed.

Why four: with the durations of one hosted run (1,627 files, 47.8 minutes at two workers), Vitest's
split by path gives shards of 13.6, 12.3, 10.9 and 11.0 minutes. Six give 9.6 minutes for the longest
and take two more of the account's concurrent jobs for every run.

### Reserving a slot

A bare idle count lets a burst of runs all see the same free slots, so `pick runner` asks the hub to hold a slot for the run:
it POSTs `{"repo": ..., "reserve": "<run id>-<attempt>"}` with a GitHub OIDC token (`permissions: id-token: write`,
audience `runner-hub`). The hub checks the token, then answers 1 if it reserved a slot (the job goes to the self-hosted
runners) or 0 if the job would wait there longer than `HUB_RESERVE_MAX_WAIT_SECONDS` (it runs GitHub-hosted, which would
have been no slower). The hub releases the reservation when the job it was made for reaches the queue. Until #2708 that job was
`check (node 24)`; whether the hub knows it by that name is not confirmed. If it does, a reservation for `runtime` lasts
until it expires. A request without a valid
token still gets the idle count, from any address, as before. See the hub's `docs/SCHEDULING.md`.

The token goes only to an `https://` health URL, and curl is held to https even across a redirect: any other URL is not
asked and the job runs GitHub-hosted. A `200` answer is taken as it is, a reservation refused (`0`) included. Only a `405` or
`501`, which an endpoint that predates reservations gives to a POST, makes the job read the idle count with a plain GET
and no credentials; any other failure counts as zero, as before.

Every failure to ask counts as zero: no `CI_RUNNER_HEALTH_URL`, DNS, a curl timeout, a non-200 response,
non-JSON, or a non-numeric count. The step runs under `bash` with `pipefail`
and checks curl's own exit status, so a response that was partly written before
curl failed is also discarded.

On the self-hosted runners the pnpm cache is left empty because `setup-node`
restores through GitHub's Actions cache service, which the runners' proxy only
tunnels. `pnpm install` fetches from the npm registry instead, and the proxy caches
those tarballs. The worker count is 20, where a sweep of the full suite with coverage
stopped getting faster (8 workers 134 s, 16: 82 s, 20: 75 s, 24: 73 s, 31: 75 s); more
workers only add CPU contention.

Memory, measured in a throwaway container with the runners' settings (a 12 GiB memory
limit, the Vitest order cache restored), running `pnpm run test:coverage` after install and build, sampled once per
second. Peak working set and swap in use during the test step:

| Workers | RAM limit | Test step | Peak working set | Peak swap |
| --- | --- | --- | --- | --- |
| 16 | 12 GiB | 86 s | 6.6 GiB | none |
| 20 | 12 GiB | 82 s | 7.4 GiB | none |

Every run passed all tests, and the peak left about 4.6 GiB of room under that 12 GiB limit.
The runners' limit is now 16 GiB, raised for lint (below, before lint was sharded). An 8 GiB limit also held 20 workers
(7.5 GiB peak, no swap). Before the test helper change below, the same runs reached the 12 GiB
limit and used 1.4 to 5.3 GiB of swap. The cause was the test fixtures. They
replaced `fs.readSync` with `vi.spyOn`, which keeps the arguments of every call, buffers
included, until the spy is restored. The code under test calls `readSync` in a tight
loop, so each of the 15 scenario test files in `controlled-owned-read`,
`controlled-standing-workflow` and `initial-approval-owned-read` held 0.4 to 1.8 GiB of
ArrayBuffers while its JS heap was under 250 MB. `packages/cli/test/intercept-read-sync.ts`
now replaces `readSync` without recording calls.

If memory grows again, find the cause before raising the limit or lowering the worker
count. Capping Node's heap (`--max-old-space-size`), the young generation
(`--max-semi-space-size`) or the malloc arenas (`MALLOC_ARENA_MAX`) did not help, and
neither did switching coverage off. Those settings do not reach ArrayBuffer memory.
`--logHeapUsage` shows live heap per test file, but it does not show ArrayBuffers.
Sampling `process.memoryUsage().arrayBuffers` in each test process does.

Only `runtime` moves. Every other job always runs on GitHub-hosted runners.

## The jobs and the verdict

- `static checks (node 24)`: typecheck, the design tokens, format and lint. They read the sources
  only, so they run beside the build and tests instead of in front of them.
- `runtime tests (node 24)`: build, retry acceptance, the compiled smoke and the launch checks, and on
  the self-hosted runners the suite with coverage.
- `test (shard N/4)` and `merged coverage (node 24)`: the suite on GitHub-hosted runners (above).
- `check (node 24)`: needs every other job and passes only if all succeeded. A failure, a skip or a
  cancellation of any one fails it. The two suite jobs must be skipped where the suite was not split,
  and on a manual run without `full_tests`. The rulesets of release lines and feature branches require
  this name. The job checks nothing out and holds no permissions.

Each job that runs the change classifies it itself (below) as a step, so none waits for a job that only
does that. When a static check fails the tests still run to the end, which costs their runner minutes and
reports both results in one round.

## Every code change runs everything

A pull request that changes only the ordinary prose listed in `tools/ci-shadow/ordinary-docs.v1.json`
gets text and local-link checks (`tools/ci-shadow/check-docs.js`) instead of the build and tests.
`tools/ci-shadow/docs.js` decides that from the exact base, head and merge commits: every changed path
must be a modified regular file on the list, everything else in the tree must be unchanged, and the
classifier and its list must be the same on both sides. Anything it cannot prove counts as code. A new
reader of a listed file must take it off the list.

Every other change runs the whole suite. Until December 2026 a selector tried to pick the affected test
files, with an advisory comparison against full runs. It chose the full suite for all 254 plans that
were looked at, and planning took most of a minute in each run, so it was removed.

## Lint memory

Typed lint builds a TypeScript program for the project each file belongs to. The root
`tsconfig.json` holds every package's sources and tests, and until December 2026 `pnpm run lint`
ran one ESLint over the whole repository, so it built that whole program at once (and each
ESLint thread built its own copy). Single-threaded, that outgrew a 4608 MB heap and then a
6144 MB one: by mid-December the live heap after a `Mark-Compact` was about 5.9 GB, and a run
at 8192 MB peaked at 7.2 GiB RSS.

`tools/lint.js` now lints one package at a time. Each directory under `packages/` gets its own
ESLint process, and one more process lints everything outside `packages/`. Each process points
the root project's type-aware rules (`ORRERY_LINT_PROJECT`, read by `tools/eslint-config`) at a
generated tsconfig (`node_modules/.cache/orrery-lint/`) that extends the root one but includes
only that package's share of its `include`. That program holds the package and what it
imports, not the whole repository. The renderer, the dashboard and the other projects with
their own tsconfig are unchanged. The shard outside `packages/` also includes the declaration
files there, which the root program reaches only through a package's imports. Findings match
the single run, except that Node code no longer sees the DOM types the renderer's
`/// <reference lib="dom">` used to leak into the whole root program.

Measured on single-threaded ESLint with a 4096 MB heap (December 2026):

| Shard | Peak RSS | Wall time |
| --- | --- | --- |
| app (with its renderer) | 3.3 GiB | 55 s |
| outside `packages/` | under 3.3 GiB | 15 s |
| agents, daemon, engine | about 2.3 GiB | 20-30 s |
| every other package | under 1.4 GiB | under 15 s |
| whole repository, one at a time | 3.3 GiB | 210 s |
| whole repository, 3 at once | 3.3 GiB per process | 95 s |

`ESLINT_CONCURRENCY` now sets how many shards run at once, each single-threaded. `tools/lint.js`
budgets `SHARD_BYTES` (4 GiB) per shard plus a 1 GiB reserve, so the runners' 16 GiB limit
fits 3 and 12 GiB fits 2. `ci.yml`'s static job sets it to 2 on its 16 GB GitHub-hosted runner. The
release check sets it to `off` and lints one shard at a time. Both use a 6144 MB heap.

If lint memory grows, find the largest shard first: `tools/lint.js` prints each shard's time.
Rerun that shard by hand after one `pnpm run lint` has written its tsconfig:
`ORRERY_LINT_PROJECT=$PWD/node_modules/.cache/orrery-lint/tsconfig.<package>.json node --trace-gc node_modules/eslint/bin/eslint.js packages/<package>`,
and take the largest size after a `Mark-Compact`. A package that outgrows the budget can be
split further (its tests apart from its sources) before the heap or `SHARD_BYTES` is raised.

## Retry pilot

A self-hosted runner can opt in to one retry per failing test by setting `VITEST_RETRY=1` in its
environment. It is a selector, not a Vitest setting: `vitest.config.ts` does not read it. Only the
`Test with coverage` step of `ci.yml`, and only on a `pull_request` event, turns it into
`--retry=1`; any value but `1` counts as 0. The retry acceptance step, the hosted shards, pushes, the
merge queue, manual runs and every other workflow run without retries, whichever runner
they land on.

When the retry was on, the next step (`tools/retry-report.js`) says how many tests failed and then
passed: a warning on the run when there are any, the files in the job summary and the test names in
the log. Failure messages are left out because an assertion can print anything. A report it cannot
read is stated as unknown, not zero. The step never changes the job's result.

## Stopping early

On a pull request, the full suite (`Test with coverage` in `ci.yml`) stops after its first failed
test. In December 2026 the first failure showed about 3 minutes into an 8.8 minute test step, and 43%
of the test minutes in 61 failed steps came after it.

- A test counts as failed only after its last retry, so one that the retry pilot rescues does not
  stop the run.
- **A red pull request can hide more failures.** To see them all, start `ci.yml` by hand on the
  branch with `full_tests` ticked. Its `bail` input is the number of failed tests to stop after; the
  default `0` never stops. Anything but a whole number fails the step.
- Pushes and the merge queue always run everything. So do the retry acceptance step and
  every other workflow: the limit is an argument of this step and the shards', not an environment
  variable or a Vitest setting.
- A hosted shard stops by itself and the other three go on, so up to four failures can show.
- A stopped run publishes no coverage (Vitest writes none when a test failed). The next step
  (`tools/partial-suite.js`) says in a warning and the job summary how many test files never started
  or were cut short. The retry report calls its count partial.

## Vitest file-order cache

Vitest starts the longest test files first, from the per-file durations it cached on
earlier runs (`node_modules/.vite/vitest/<hash>/results.json`). An ephemeral runner has
no earlier run. Without the cache the full suite with coverage at 20 workers took about
98 s, against about 79 s with it (three runs each; the machine was not idle).

The runners keep one copy in the `vitest-order` volume, mounted read-only for jobs at
`/var/cache/vitest-order`; the `runtime` job copies it into place before the tests run.
Jobs never write it. The runner stack updates it after a job exits, only when GitHub
reports that this runner just completed a successful `push` to `main` and the workspace
is at that commit, and only from entries it rebuilds itself (passing files, numeric
durations, at most 5000, none older than 30 days). The file only orders test files: a
missing, stale or wrong one costs speed, never correctness.

## Temporary files

Each self-hosted runner container mounts `/tmp` as a 512 MB `tmpfs` that starts empty; the
suite at 20 workers outgrew it (ENOSPC, December 2026). The `runtime` job sets `TMPDIR` to `$RUNNER_TEMP/tmp` before anything else runs, so
`os.tmpdir()`, `mktemp` and other tools that honor `TMPDIR` write to the job's own temp
directory, which the runner clears between jobs. That keeps the test suite's temporary
repositories off `/tmp` when `/tmp` is short and the job's temp directory has room. It is
not a guarantee: anything that writes to a fixed path, or to the root filesystem for other
reasons, still fails if that disk is full. The step prints `df -h` and `df -i` for `/tmp`
and `$RUNNER_TEMP` first, so the log shows which filesystem is short of space or inodes
when a job does run out.

## Known limit: the idle count is a snapshot

The choice is made once, when `pick runner` runs. If another job takes the last idle
runner after that, `runtime` queues on the self-hosted label until a runner frees.
It does not fall back to hosted by itself.

## Forcing GitHub-hosted runners

Set the repository variable `CI_FORCE_HOSTED` to `true` (Settings, Secrets and
variables, Actions, Variables). The picker then skips the health request and selects
`ubuntu-24.04`. Re-run the workflow for it to apply: a run that already picked a runner
keeps its choice. Delete the variable or set it to anything else to return to
automatic selection. Use it when a job is stuck queued on the self-hosted runners or they are down for
maintenance.

## Pull requests from forks

The picker always selects `ubuntu-24.04` when the pull request's head repository is
not this repository, so the stock workflow never sends fork code to the self-hosted
runners. That check lives in `ci.yml`, and a fork's pull request runs the `ci.yml`
from its own branch, so a fork can remove it or set `runs-on` to a self-hosted label
directly. The real gate is the repository setting that requires approval before
workflows from forks run (Settings, Actions, General). It must stay on, set to require
approval for all outside collaborators. Before approving a fork's run, check whether
it changes anything under `.github/`.

## Merge queue

Merge-queue candidates (`merge_group` events) always get `ubuntu-24.04`. The event carries no
pull request metadata, so the picker cannot tell a fork's candidate from a same-repository one,
and it fails to hosted rather than to trusted. The candidate run is the full suite with coverage
thresholds.

## Release lines and feature branches

`ci.yml` also runs on `release/X.Y` and `feature/**` branches and pull requests into them, with
the same picker. That adds no new trust level: those branches live in this repository, so only
collaborators with write access (or the release App, for `backport/*` and `feature-sync/*`)
can push them, exactly as for a same-repository pull request into `main`. The fork rule above
keys on the head repository, not the base, so a fork's pull request into a feature branch gets
GitHub-hosted runners too.

## What the self-hosted runners can reach

The runner stack lives outside this repository, and its isolation details are kept
with it, not here. What this repository's workflows can rely on: each runner takes
one job and is reset before the next; jobs run as a non-root user with no host mounts
and no Docker socket; their only route out is a proxy that refuses private and
loopback destinations; and the only credential a job holds is its `GITHUB_TOKEN`
(`ci.yml` keeps `permissions: contents: read` and `persist-credentials: false`). PR code
(install, build and test steps) runs on these machines, so treat them as running
untrusted-by-default code.

In this repository `ci.yml`'s `runtime` job selects the `tyler` label on its own. The Linux jobs of `app-smoke.yml` (manual runs and release calls),
and `release-publish.yml`'s `verify` job ("verify the merge commit", the release's test work, with a read-only token, `ci.yml`'s worker cap and pnpm cache choice for the runner it gets, and single-threaded lint whatever the runner's `ESLINT_CONCURRENCY` says),
use it too when the health endpoint reports at least one idle runner, and GitHub-hosted
`ubuntu-24.04` otherwise; [`tools/linux-runner.js`](../tools/linux-runner.js) makes that
choice once per run, and `CI_FORCE_HOSTED` applies to it as well.

`desktop.yml`'s Linux packaging leg is GitHub-hosted for now. Building the x64 and arm64
archives ran the self-hosted hosts out of disk, so `desktop.yml` passes `FORCE_HOSTED: "true"`
to `tools/linux-runner.js`. To go back to picking, restore the expression the comment above that
step names (`hosted_only`, else `CI_FORCE_HOSTED`) in place of the literal `"true"`.

On the hosted fallback a step installs xvfb if it is missing and loads an
AppArmor profile that lets the one Electron executable the job launches (the development
Electron, or the packaged `linux-unpacked/orrery-desktop`, resolved through symlinks) create the
user namespaces Chromium's sandbox needs. Ubuntu 24.04's restriction stays on for
everything else, and the step checks that an unrelated program is still refused. The
profile is otherwise unconfined, so it is a scoped exception, not a sandbox for the app.
It is also no boundary against the job's own code: the executable sits in the
runner-writable workspace and the job user has passwordless sudo on these VMs. The step
runs only on GitHub-hosted runners, never on a self-hosted one. Every other job runs on GitHub-hosted runners, including
`release-prepare.yml`, `release-publish.yml`'s other jobs, `changelog.yml` and
`codeql.yml`, which hold write tokens or deploy keys. In `release-publish.yml` the release's
identity and authorization (the exact commit, its lane and review, and the version) come only
from the GitHub-hosted `check` job, and every job that writes or dispatches takes them from
there; `verify` only passes or fails the commit `check` pinned. Its runner picker gets the
health endpoint only for a real release dispatched from the default branch or a merged release
pull request, so a rehearsal (`dry_run`), whose ref may be any branch, stays GitHub-hosted. A rehearsal also restores and saves no Actions caches (pnpm store, Electron downloads) in
`verify`, `desktop.yml` or `app-smoke.yml` (their `caches` input), because it runs its ref's
install scripts in the default branch's cache scope, where trusted runs would restore them. `tyler` is the only self-hosted
label; a new workflow that targets it takes on the same assumptions.
