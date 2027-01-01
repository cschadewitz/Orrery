# Releasing

A release of Orrery is a git tag, a GitHub release, and the `CHANGELOG.md` section they
both quote. Nothing is published to a registry: every package under `packages/` is
`private: true` and they move in lockstep, so there is exactly one version for the whole
repository, held in the root `package.json`.

Releases start at `0.2.0`. `0.1.0` was the untagged groundwork commit.

## The unit of release is a milestone

A milestone is the story: a set of issues that together make a coherent thing to announce.
Closing it proposes the release.

1. Every issue in the milestone carries one **bump label** — `release:major`,
   `release:minor`, `release:patch`, or `release:none` for internal churn nobody upgrading
   needs to know about. An issue with no bump label counts as `release:none`, and the
   release pull request lists those issues so an under-bump is visible rather than silent.
2. Each pull request drops its entry into `changelog.d/` as a **fragment** — one file per
   entry, named `<issue>-<slug>.<section>.md`, holding the bullet(s) verbatim. This is the
   part that matters: the notes are written when the change is fresh, by whoever made it,
   and releasing never has to reconstruct them from commit subjects. The manually dispatched
   Changelog workflow can check a PR number for `packages/` changes without a fragment,
   honoring the `no-changelog` label. It no longer runs automatically on PR events.
   `changelog.d/README.md` has the naming and the four sections; `node tools/release.js notes
   --unreleased` renders what is pending.
3. When the work is done, **close the milestone**. `release-prepare.yml` checks that no
   issue in it is still open, takes the highest bump label, computes the next version, and
   opens a `release: vX.Y.Z` pull request that bumps `package.json`, renders the fragments
   into a dated changelog section and, for a final, deletes them (a candidate keeps them). The pull request targets the version's
   release line `release/X.Y`, which a new minor's first candidate creates from `main`
   ([Release lines](#release-lines)).
4. Review that pull request. Its body is the release body verbatim — to change the notes,
   edit `CHANGELOG.md` on the release branch.
5. **Merge it.** `release-publish.yml` re-runs `ci.yml`'s full check path against the
   merge commit — typecheck, design-token freshness, format, lint, build, the no-skip
   CLI/ACP retry acceptance, the tests with production MCP acceptance required, and the
   compiled-CLI smoke test, in that order and under the same worker bound — runs the
   reusable desktop smoke and three-platform type-proof checks against that same commit,
   builds the desktop and daemon artifacts from that same commit (`desktop.yml`, below),
   then tags `vX.Y.Z` and publishes the release with the changelog section as its body,
   the artifacts attached, and GitHub's generated list of merged pull requests appended
   underneath. A **final** (`0.7.0`, no prerelease suffix) stops short of that: see
   [Publishing a final](#publishing-a-final).

Closing a milestone stops at a pull request on purpose. A milestone can be closed by
accident and reopened; a published tag cannot be unpublished cleanly. One merge click is
the whole cost of that safety.

**Theme milestones never release.** Only a release milestone proposes a release: its title is
a version (`0.9.1`, `0.10.0`, `0.9.0-rc.1`), or its description pins one with a
`Release: vX.Y.Z` line of its own (the same words inside a sentence are not a pin). Closing any other milestone (`Docker images`, `CI and tooling`) runs
**Release (prepare)**, which notes in its summary that the milestone is not a release
milestone and stops, whatever `release:*` labels its issues carry (#1818).

**The release pull request shows no CI checks.** GitHub does not start a workflow run from
an event created with `GITHUB_TOKEN`, so the PR that `release-prepare.yml` opens never
triggers `ci.yml`. That is why `release-publish.yml` re-runs the full check set against
the merge commit before it tags: the verification happens, just after the merge rather
than before it. Only `ci.yml`'s coverage thresholds are left out: they are `main`'s
ratchets, and the push the merge makes still runs them in `ci.yml`, without gating the tag.
`tools/test/release-workflow.test.js` fails if the release job's order, production flag,
retry acceptance or worker bound drift from `ci.yml`'s. If `release-publish.yml` fails,
the version bump is on the release line with no tag against it — fix forward, then run
**Release (publish)** from the Actions tab (workflow from `main`) against the line's head (or
the fixed commit on it). It publishes whatever version that commit's `package.json`
holds, through the same checks, builds and tag step, and refuses if the tag already
exists. Re-running the failed run is not the same thing: a re-run uses the workflow files
of the commit it first ran on, so a fix to the workflows never reaches it; and closing the
milestone again cannot help, since `prepare` refuses to bump to a version the line already
carries. Giving `release-prepare.yml` a personal
access token instead of `GITHUB_TOKEN` would move the checks back onto the PR, at the cost
of a token to store and rotate; that trade is only worth making if `main` ever gains
required status checks.

### Publishing a final

A final becomes the repository's "latest", so its page must offer only signed or validated
downloads. The Windows installers `release-publish.yml` builds are unsigned, and only the
Ubuntu 24.04 amd64 `.deb` has native install acceptance. So for a final, `publish` creates
a **draft** through the API, targeting the merge commit, with the Ubuntu amd64 `.deb`
attached and nothing else: no tag exists yet, nothing is latest, and no feed step runs. It
takes the release id from the creation response, uploads by that id, and reads the draft
back (still a draft, the intended commit, exactly the `.deb` with this run's digest) before
the job summary reports the id. The run's other builds stay in its workflow artifacts.

Work on the draft **by id, never by tag**: a draft has no tag yet, and the API can report
its `tag_name` as a temporary `untagged-…` value. With `R=cschadewitz/Orrery`, `ID`
the release id from the job summary, `SHA` the commit and `V` the version:

1. **Automatic** while the repository variable `ORRERY_RELEASE_AUTO_SIGN` is `true` (off by
   default): the same run's `sign` job dispatches **Windows signed (spike)** from `main` with
   `source_sha` set to `SHA` (while the release line still matches it outside notes, docs and
   workflows; later product drift on the line makes the source check refuse it, and merges
   to `main` never do). Dispatching
   changes no protection: the signed run still waits on whatever the `windows-signing`
   environment requires. Removing its required reviewer is a separate setting (the owner
   chose no reviewer, main only, on 2026-11-21).
2. The signing run itself checks Authenticode status `Valid`, a timestamp, the expected
   publisher, and that `latest-x64.yml` `files[0]` (`url`, `size`, base64 **SHA-512**)
   describes exactly `Orrery-$V-win-x64.exe`.
3. **Automatic** (same switch): the signing run's last job dispatches **Release (attach
   signed installer)** (`release-attach-signed.yml`, `tools/deploy/release-attach.sh`) with
   its own run id. It is a dispatch, not a `workflow_run`, because GitHub starts no
   `workflow_run` for a run the workflow token dispatched, which is how the sign job starts
   it. A failed dispatch does not fail the signing run: its `hand-off` job shows the failure
   and the 6-hourly reconcile below attaches that run anyway. The attach waits for the
   signing run to finish, then checks the signing run itself: a successful `windows-signed.yml` run of this repository, dispatched from
   `main`, with exactly one unexpired signed artifact. It finds the one final draft targeting
   `SHA`, re-checks both installers' (x64 and arm64) signature, timestamp and publisher,
   records the run and each installer's digest in the draft's notes, then uploads them by id
   (x64 first) and reads them back. Before each write it re-reads that exact draft (still a
   draft, same target and name, only the `.deb`, `.deb` + x64 `.exe` or `.deb` + both
   `.exe`s, no other run's record) and stops if anything changed.
   Because the record comes first, an interrupted upload is resumed with the same run, and a
   later signing run of the same commit is refused. A reconcile every 6 hours re-dispatches
   the attach for any final draft missing an installer or record (the recorded run if there
   is one), which also adds arm64 to a draft attached x64-only; an installer attached by hand
   without a record is left alone. A rerun is a
   no-op; different bytes under the same name stop it. Its summary gives the installer's **SHA-256**. To check by hand:
   `gh api repos/$R/releases/$ID --jq '{draft, name, tag_name, target_commitish, assets: [.assets[] | {name, digest}]}'`
   must show `draft: true`, `name: "v$V"`, `target_commitish` equal to `SHA`, and exactly the
   `.deb` and the two `.exe`s (plus the three server bundle files of step 3a). `tag_name` may
   read `v$V` or `untagged-…`; step 6 sets it.
3a. **Automatic, from the 0.8 line on** ([The server bundle](#the-server-bundle)): the same Release (publish) run's `server-bundle` job dispatches
   **Release (server bundle)** (`release-server-bundle.yml`) for `SHA`, which builds, signs,
   checks and attaches the headless server bundle ([The server bundle](#the-server-bundle))
   and records it in the draft's notes. A reconcile every 6 hours re-dispatches it for any
   release still ahead of Latest, or of its own older line, without that record. Step 6 refuses a final from that line without it.
4. If either automatic step did not run (the switch is off, or the signing run was refused),
   dispatch **Windows signed (spike)** for `SHA` by hand, then **Release (attach signed
   installer)** with that run's id (`signed_run_id`); with the switch on the attach follows
   on its own. Attaching entirely by hand (no record, so the feed must then be dispatched by
   hand too) is
   `gh api -X POST -H 'Content-Type: application/octet-stream' "https://uploads.github.com/repos/$R/releases/$ID/assets?name=Orrery-$V-win-x64.exe" --input <file>`.
5. Run native acceptance on the exact staged bytes before anything is public: the signed
   x64 `.exe` and the Ubuntu amd64 `.deb`, each with a digest equal to what step 3's check
   shows on the draft (signature, install, first launch, a built-in sample, reopen). The
   signing run's checks in step 2 are not that acceptance. If either fails, stop: the draft
   stays a draft and nothing is public.

   The arm64 `.exe` is accepted **automatically** (#889): the attach dispatches
   **Release (accept Windows arm64)** (`release-accept-arm64.yml`) for the draft once both
   installers are attached (the 6-hourly reconcile dispatches it again for a draft still
   waiting). It downloads the draft's
   exact arm64 bytes, and on a GitHub-hosted Windows arm64 machine re-checks the signature,
   installs it silently over the newest earlier published final from 0.7.1 on that has an
   arm64 installer (a fresh install only when the full release list, read successfully, has
   none; finals before 0.7.1, whose arm64 installers carry no signing or acceptance records,
   are never the baseline, so 0.7.1 itself is accepted as a fresh install), checks
   the reported version, that the installed `Orrery.exe` is a signed ARM64 binary, and that
   the app starts and reaches a live connection to its bundled daemon. Only then does it
   keep an `arm64-acceptance-evidence` artifact (release id, version, commit, digest, mode,
   prior version and digest; 90 days) and record `<!-- orrery-arm64-accepted: RUN sha256:… -->`
   in the draft's notes, pointing at that run. It retries after every attach run (including
   the 6-hourly reconcile) and can be dispatched from `main` with a `release_id`. If it keeps
   failing and the release must not wait, dispatch it with `x64_only` and the `release_id`:
   that records `<!-- orrery-x64-only -->` in the draft and removes its arm64 installer, and
   attach, reconcile, acceptance, publication and the feed all keep to that decision.

   A recorded server image is accepted **automatically** too, on both architectures, by
   **Release (accept image)** ([Acceptance of the server image](#acceptance-of-the-server-image-incubating-1869)).
   If it fails and the release must not wait, dispatch it with `drop_image` and the
   `release_id` while the image is optional.

   The Windows upgrade part runs by itself. Once the installer is attached, step 3's
   workflow dispatches **Release (upgrade check)** (`release-upgrade-check.yml`) for the
   draft. It upgrades from the current Latest, or, for a
   [patch of an older line](#a-patch-of-an-older-line), from that line's newest final; read
   "the Latest" below as whichever it is. On a GitHub-hosted Windows runner it verifies the
   signatures of the Latest's installer and the draft's, writes a store with the Latest release's own
   `orrery demo` (built from the commit its tag resolves to), installs the Latest, opens the store in its app, then
   installs the draft's installer over it. The candidate's app must open the same store in
   place: stamped with the store format and its version, no format backup, every run still
   listed. The Latest's daemon must still read the stamped store, and the candidate must
   refuse a store stamped by a newer format without changing it
   (`packages/app/test/windows-upgrade/store-upgrade.spec.ts`). Both installers' bytes are
   checked against the draft's and the Latest's asset digests first, and the Latest's CLI is
   built from the commit its tag resolved to. A pass is recorded in the draft's notes as
   `<!-- orrery-upgrade-check: RUN sha256:… from vX.Y.Z -->`, and the run's record job is named
   as its receipt: the draft's release id, version, commit and installer digest, and the same
   for the Latest. The attach's 6-hourly reconcile dispatches the check again for a fully
   attached draft with no record for its installer from the current Latest (never while one
   is waiting or running, and at most three runs per draft). Every job that writes to a draft
   shares one queue that keeps all waiting members (`queue: max`). To run it by
   hand, dispatch it from `main` with `release_id=$ID`. The check does not yet exercise
   carryover: automatic desktop carryover has shipped (#897), but a candidate that changes the
   store format still fails it until the check is extended to prove that path. The store epoch
   is unchanged for 0.9 (`release-compatibility.json`).
6. Publish by dispatching **Release (publish final)** (`release-publish-final.yml`) from
   `main` with `release_id=$ID`, `version=$V`, and what step 5 accepted: `source_sha=$SHA`,
   `deb_sha256` and `exe_sha256` (the digests of the exact files that passed). Immediately
   before publishing it compares all of them with the draft: still a draft, named `v$V`,
   targeting `SHA`, exactly those two assets with those digests, and the installer's digest
   equal to the signing record. It also needs either the arm64 installer the same signing
   run recorded, with acceptance verified against the acceptance run and its evidence
   (`tools/deploy/feed-arches.js verify`), or the x64-only decision with no arm64 installer,
   and, from the 0.8 line, the server bundle with its receipt ([The server bundle](#the-server-bundle)): the three
   files with exactly the digests its one record names, the signed manifest naming this
   version, commit and archive digest, and a successful receipt job of the recorded Release
   (server bundle) run committing to this release id, version, commit and those digests. It refuses a version that is neither newer than the current
   Latest nor a [patch of an older line](#a-patch-of-an-older-line), a draft without exactly one x64 upgrade check record pointing at a successful run
   whose receipt names exactly this draft, its x64 installer and the release it upgrades from and its
   installer (step 5), and an existing tag at another commit, publishes with the tag and target stated
   explicitly, and reads back the published digests, the tag and Latest. It shares one queue
   (`release-draft-writes`, which keeps every waiting job) with every job that rewrites a
   release's notes, including the signed attach and the server bundle's attach, so none of
   them interleave; publish only through it, not by editing the
   draft by hand.
7. Where the desktop feed is enabled, publishing feeds that signing run automatically
   (step 6 dispatches **Desktop feed (automatic)**, which dispatches **Desktop feed (publish signed)**; see
   [UPDATING.md](UPDATING.md)). Check that run went green.
8. Publish the user docs for the version. The site (Orrery-Docs) deploys from its `main`, so pages
   about something new in `$V` wait in an approved pull request there, marked as held for `$V`,
   and must not merge before step 6. For each one, on Node 24:

   ```sh
   # Here. The extractor reads the built dist files, so build the tag in a fresh worktree:
   # an older checkout could hand it another revision's output.
   git fetch origin tag "v$V"
   git worktree add --detach "../orrery-v$V" "v$V"
   (cd "../orrery-v$V" && pnpm install --frozen-lockfile && pnpm exec tsc -b packages/cli)
   # In Orrery-Docs, on the held pull request's branch:
   npm run reference:extract -- --orrery <path to that worktree>
   npm run build
   ```

   Commit the regenerated reference to the held pull request, work through what its description
   leaves for the release, and merge it. With nothing held, still
   regenerate the reference in a pull request of its own.

If `publish` fails or is re-run for a final, it refuses to make a second draft while any
draft named or tagged `v$V` exists, and prints their ids. Reuse such a draft when step 3's
checks pass for the commit you mean to release (upload the `.deb` by id if it is missing).
Delete a draft only when its target or assets are wrong, then dispatch **Release
(publish)** again. More than one draft for the version is always a stop: delete the extras
after checking which one, if any, is valid.

### The server bundle

From the 0.8 release line (`SERVER_FROM=0.8.0` in `tools/deploy/release-attach.sh`: the 0.8.0
release candidates and every final from 0.8.0 on), every real release also carries a prebuilt
headless server (#876), for servers that should install and update without a toolchain, `gh`
or a clone. Releases before it (0.7.x, including 0.7.1) keep their approved desktop asset set:
nothing is dispatched, reconciled or required for them, and server files on such a draft are
unexpected assets.

| File | What it is |
|---|---|
| `orrery-server-X.Y.Z-linux-x64.tar.xz` | One directory: `orrery-daemon.mjs` (the CLI, daemon and ACP facade, bundled by `build-daemon.js --server`), the two programs it starts beside itself (`native-io-worker.js`, `scripted-agent/main.js`), `runtime/bin/node` (the Node 24 the release workflow built with, and its licence), the shipped `workflows/` and `templates/`, `release-compatibility.json` and `orrery-server.json`. |
| `orrery-server-X.Y.Z-linux-x64.manifest.json` | Version, source commit, the archive's name, size and **SHA-256**, the entry, the Node version and the compatibility contract. This is the file that is signed. |
| `orrery-server-X.Y.Z-linux-x64.manifest.json.sigstore.json` | The manifest's Sigstore bundle: a keyless cosign signature with its short-lived certificate and transparency-log entry. |

**Release (server bundle)** (`release-server-bundle.yml`) produces them, unattended, from
`main`: it confirms the release `vX.Y.Z` targets the commit and the commit is on the version's
protected line `release/X.Y` (`release-lane.js on-lane`, through the API), builds
that commit, assembles the archive (`tools/deploy/server-bundle.py`, deterministic for its
inputs), signs the manifest with `cosign sign-blob` using the job's GitHub OIDC identity (no
key exists anywhere to store, rotate or leak), stages the signed files with
`orrery-release.py stage --bundle` inside a `python:3.12-slim` container that has no `gh`, `git`,
`mise`, `pnpm` or Node, and only then attaches them by release id and records their digests in
the release notes (`<!-- orrery-server-run: RUN archive manifest signature -->`).

The expected signer is recorded in `tools/deploy/orrery-release.py` (`BUNDLE_SIGNER` and its
neighbours): the certificate must name
`https://github.com/cschadewitz/Orrery/.github/workflows/release-server-bundle.yml@refs/heads/main`,
issuer `https://token.actions.githubusercontent.com`, trigger `workflow_dispatch`. A pull
request's runs carry a `refs/pull/…` identity and can never match. Moving or renaming the
workflow is therefore a change to that constant in the same pull request, and servers
verify with the adapter they have installed, so update the adapter on servers first.

**Timing.** A final stays a draft until its bundle is attached: Release (publish final)
refuses it without the bundle's **receipt**, which it checks right before publishing. The
receipt is the one well-formed record (a missing record waits; a duplicate or malformed one
is a stop to fix by hand, and is never written over), the three files with exactly the
recorded digests, the signed manifest itself naming this version, commit and archive digest,
and the recorded run: a successful Release (server bundle) dispatch from `main` of this
repository whose run name is `Release (server bundle) vX.Y.Z at SHA`, whose signing and
clean-host jobs passed, and whose attach job passed under the name
`server bundle receipt: release ID vX.Y.Z SHA sha256:R`. `R` is the SHA-256 of
`orrery-server-receipt/1 release=ID version=X.Y.Z sha=SHA files=A M S` (the three files' digests,
`sha256:`-prefixed, archive first), computed by the clean-host job from the exact files it
verified, only after it passed; the attach job uploads only files with those digests. So the
receipt is evidence from the trusted run itself, independent of the notes and the draft. A **release candidate** is different: it is published as
soon as Release (publish) finishes, and its bundle is attached asynchronously by the run that
job dispatches (normally within half an hour). Until the record is in its notes the rc has no
usable bundle, and `orrery-release.py stage --bundle` refuses it with "no complete server bundle
yet". Check with
`gh release view vX.Y.Z-rc.N --json body,assets --jq '[(.body | test("orrery-server-run")), [.assets[].name | select(startswith("orrery-server-"))]]'`.

Dry runs build no server bundle: a rehearsed ref is untrusted and is never signed.

#### The linux-arm64 server bundle (incubating, #1858)

From the 0.10 release line at the earliest (`ARM64_SERVER_FROM=0.10.0` in
`tools/deploy/release-attach.sh`), and only for a release commit whose own
`tools/deploy/server-bundle.py` assembles it, a release may also carry the headless server
for Linux arm64 hosts: `orrery-server-X.Y.Z-linux-arm64.tar.xz` (exactly the linux-x64 layout,
deterministic the same way, with `runtime/bin/node` the AArch64 build of Node 24 that
`actions/setup-node` installs on the arm64 runner), its `.manifest.json` (`platform:
linux-arm64`) and its `.manifest.json.sigstore.json`. The Docker images build their linux/arm64
variant from it.

The same **Release (server bundle)** run produces it, in jobs of its own beside the linux-x64
ones: `build-arm64` builds the release commit natively on a GitHub-hosted `ubuntu-24.04-arm`
runner (no emulation), `sign-arm64` signs the manifest with **the same identity** as linux-x64
(this workflow on `refs/heads/main`, so `BUNDLE_SIGNER` is unchanged and existing servers verify
both the same way), `verify-arm64` stages it with `orrery-release.py stage --bundle` in the
same clean `python:3.12-slim-bookworm` container, pinned by its multi-architecture index digest,
on an arm64 runner (so with the pinned arm64 cosign),
and `attach-arm64` attaches it. Its record is
`<!-- orrery-server-linux-arm64-run: RUN archive manifest signature -->`, and its receipt job is
named `linux-arm64 server bundle receipt: release ID vX.Y.Z SHA sha256:R`, where `R` is the
SHA-256 of `orrery-server-receipt/1 platform=linux-arm64 release=ID version=X.Y.Z sha=SHA files=A M S`;
its signing and clean-host jobs are `sign the linux-arm64 manifest (keyless, GitHub OIDC)` and
`stage --bundle on a clean linux-arm64 host`. The server commands of `release-attach.sh` work
on it with `SERVER_PLATFORM=linux-arm64`.

While arm64 hosts incubate the arm64 bundle is **optional** on a release, exactly like the
Windows one: a final is published without it, or with all three files, their record and its
receipt, never with only part of it; files an interrupted attach left with no record are
removed at publishing; a recorded set whose files or receipt do not match stops publishing. So
that an arm64 failure never holds up linux-x64, the arm64 jobs continue on error (the run that
linux-x64's receipt names still succeeds), and `attach-arm64` writes only after linux-x64's
attach passed in the same run or was not needed, so a recorded arm64 bundle always names a
successful run. `server-target` tells the run which bundles a release still lacks
(`build-linux-x64=`, `build-linux-arm64=`), so the 6-hourly reconcile, which dispatches once
for a release missing either, rebuilds only what is missing and never touches a recorded
linux-x64 bundle. A malformed linux-arm64 record is left for a fix by hand and does not hold up
linux-x64. The boundary is the release commit's capability, not only its line: `server-target`
reads the commit's `tools/deploy/server-bundle.py` through the API, and a commit that does not
list `linux-arm64` (a 0.10 line cut before this change reached it) gets `build-linux-arm64=false`
and is never reconciled for it.

Because the receipt of linux-x64's record names the whole run, and holds only once that run has
completed successfully, linux-x64's `attach` waits for the arm64 legs up to `verify-arm64`
(whatever they concluded; each arm64 job has a timeout, 45 minutes at most), so only the short
`attach-arm64` and `arm64-outcome` run after linux-x64's record. A run stopped before linux-x64's
`attach` recorded nothing, and the reconcile dispatches the release again. **Never cancel a
Release (server bundle) run after its linux-x64 `attach` has started**: the record then names a
run that concluded `cancelled`, which `publish` refuses, and the reconcile does not dispatch a
release whose linux-x64 bundle is recorded. To recover, remove that
`<!-- orrery-server-run: … -->` line from the release's notes by hand: the next reconcile (or a
dispatch of **Release (server bundle)** for the version and commit) builds the bundle again, and
its attach replaces the files an unrecorded attach left. A run in which an arm64 bundle was asked for and none
was recorded ends with a warning from `arm64-outcome` (`linux-arm64 server bundle not
recorded`) and a note in its summary; the release stays without it and the reconcile tries
again every 6 hours, so the same warning run after run is a persistent arm64 failure to look
at.

On a server, `orrery-release.py stage --bundle` and `fetch-bundle` take the bundle for the
machine they run on (`x86_64` is linux-x64, `aarch64` linux-arm64); `fetch-bundle --platform`
names one explicitly, for an image build that packs another architecture. Each reads only its
own platform's record. The update feed's server channel and **Add a machine** still offer
linux-x64 only.

The **Linux arm64 server bundle** check (`linux-arm64-server-bundle.yml`) proves it on every pull
request that changes how it is built: on an arm64 runner it assembles the bundle twice from
the same inputs (the archives must be identical), checks that the runtime is an AArch64
program, and runs the unpacked bundle with `tools/deploy/server-bundle-smoke.mjs` (version,
demo, `validate`, a temporary daemon's hello).

#### The Windows server bundle (incubating, #1238)

From the 0.9 release line (`WIN_SERVER_FROM=0.9.0` in `tools/deploy/release-attach.sh`) a
release may also carry the headless server for Windows x64 hosts, behind the incubating
`tailnet-hosts` work: `orrery-server-X.Y.Z-win-x64.zip` (the same layout as the Linux bundle,
with `runtime/node.exe`, Node's own Windows x64 build of the same Node version, checked against
nodejs.org's `SHASUMS256.txt`, and `native/diagnostics/win32-x64/`), its `.manifest.json` (`platform: win-x64`) and its
`.manifest.json.sigstore.json`.

The bundle's three native addons are the ones a headless daemon loads on Windows (#2413):
`first_run_windows.node` (the boot identity that clears a lock left by an earlier start, and
owner-only private files), `hook_job.node` (a command hook's Job Object, #2073) and `owned_fs.node`
(new files bound to their directory). The
`native` job builds them from the release commit on a Windows runner; like the desktop app's,
they carry no Authenticode signature of their own, and the signed manifest covers them through
the archive's digest. `server-bundle.py` refuses a Windows bundle without them. A release line
whose `server-bundle.py` has no `--native-dir` still builds a bundle without them.

**Release (Windows server bundle)** (`release-server-bundle-windows.yml`) produces them the same
way as the Linux bundle, with its own identity
(`https://github.com/cschadewitz/Orrery/.github/workflows/release-server-bundle-windows.yml@refs/heads/main`):
Release (publish) dispatches it beside the Linux bundle, and its own reconcile every 6 hours
retries a release without its record. Its clean-host job runs on a fresh GitHub-hosted Windows
machine: the pinned cosign for Windows (`cosign-windows-amd64.exe`, checked against its digest)
verifies the signature, the archive must match the signed manifest, Windows' `Expand-Archive`
unpacks it, and `tools/deploy/server-bundle-smoke.mjs` runs it with its own `node.exe` (version,
demo, `validate` and a temporary daemon's hello), then `tools/deploy/server-bundle-native-check.ps1`
shows, as a standard user, that the daemon uses its native addons. A release whose source has no
`hook_job.node`, as on `release/0.11`, is checked without command hooks (`-NoHooks`). Its record is
`<!-- orrery-server-win-x64-run: RUN archive manifest signature -->`, and its receipt job is named
`windows server bundle receipt: release ID vX.Y.Z SHA sha256:R`, where `R` is the SHA-256 of
`orrery-server-receipt/1 platform=win-x64 release=ID version=X.Y.Z sha=SHA files=A M S`. The
server commands of `release-attach.sh` work on it with `SERVER_PLATFORM=win-x64`.

While Windows hosts incubate, the Windows bundle is **optional** on a release: a final is
published without it, or with all three files, their record and its receipt, never with only
part of it. Release (publish final) checks that receipt exactly as it checks the Linux one.
An attach interrupted before it wrote its record leaves some or all of the Windows files with
no record: nothing vouched for them, and since that attach and publishing share one queue,
nothing is still writing them. Publishing removes exactly those files (each after a fresh read
that the draft still has no Windows record) and publishes without the Windows bundle, so an
interrupted attach never holds up a final. A **recorded** Windows bundle is never removed: if
its files or receipt do not match, publishing stops, and the fix is by hand as for the Linux
bundle. A
Windows bundle that arrives after the final is published is not attached (a final is only
written while it is a draft); the next release carries one.

### The server image (incubating, #1865)

From the 0.10 release line (`IMAGE_FROM=0.10.0` in `tools/deploy/release-image.sh`), and only
for a release commit that has `docker/server/Dockerfile`, a release may also have a signed
multi-architecture image of the headless server: **`ghcr.io/cschadewitz/orrery-server`**,
`linux/amd64` and `linux/arm64`. It is built from the release's own signed linux-x64 and
linux-arm64 bundles, so it needs both bundles recorded first.

**Release (server image)** (`release-image.yml`) produces it, dispatched from `main`:

- by Release (server bundle)'s last job, `dispatch the server image`, once both attach jobs
  have finished (that job continues on error, so it never changes the bundle run's conclusion);
- by Release (publish final) after it publishes a final, to add the final's tag;
- by its own reconcile every 6 hours, for any release that still lacks its image and for any
  release published in the last 7 days, whose tag it then adds if missing.

Its jobs:

| Job | Permissions | What it does |
| --- | --- | --- |
| `resolve` | `contents: write` (to read drafts) | `release-image.sh target`: `build`, `tag` or nothing. For a build, `fetch` downloads the six recorded bundle files, each checked against its record. |
| `build` | `contents: read` | Calls `docker-image.yml` (#1864) at the release commit. It builds each architecture on its own runner from the signed bundles. The Dockerfile's verify stage checks each bundle's signature against `BUNDLE_SIGNER`. The job then runs the smoke test, the hardened compose checks, the SBOM and the gated scan, and keeps the image as an OCI archive. |
| `push` | `packages: write` | `tools/docker/registry.mjs` pushes both images, then their index, by digest only, with no tag. The same images always give the same index bytes. |
| `sign the image index (keyless, GitHub OIDC)` | `id-token: write`, `packages: write` | The pinned cosign (`COSIGN_VERSION`/`COSIGN_SHA256`, as `orrery-release.py`) signs the index digest. It runs nothing from the release commit. `packages: write` stores the signature beside the image. |
| `attest` | `id-token`, `attestations`, `packages: write` | `actions/attest-build-provenance` and `actions/attest-sbom` (one SPDX SBOM per architecture), all on the index digest, pushed to the registry. |
| `verify on a clean runner (linux/ARCH)` | `contents: read`, `attestations: read` | On an amd64 and an arm64 runner with no registry credentials: pulls by digest anonymously and checks the signature against the pinned identity. It also checks that the identities of a pull request, `docker-image.yml` and `release-server-bundle.yml` are refused. It verifies both attestations, checks with `tools/docker/check-image-bundle.py` that `/opt/orrery` is exactly the release's signed bundle, and runs the release commit's smoke test. |
| record | `contents: write` | In the `release-draft-writes` queue. Writes `<!-- orrery-image-run: RUN sha256:INDEX -->` into the notes. Never replaces another record. |
| `tag the image VERSION` | `packages: write` | Points the tag `VERSION` at the recorded index, but only for a published release. An existing tag at other bytes is refused, never moved by this workflow (see **Tags** for the limit). |

The record job's name is the image's **receipt**:
`server image receipt: release ID vX.Y.Z SHA sha256:R`, where `R` is the SHA-256 of
`orrery-image-receipt/1 release=ID version=X.Y.Z sha=SHA index=sha256:INDEX bundles=sha256:M64 sha256:MARM`,
and `M64` and `MARM` are the recorded linux-x64 and linux-arm64 manifests' digests.
`release-image.sh check` proves a record before anything trusts it. The recorded run must be a
successful Release (server image) dispatch from `main` for exactly that version and commit, and
its signing job, both clean-runner jobs and that receipt job must have passed.

**Tags.** A release candidate gets `X.Y.Z-rc.N` as soon as it is recorded. A final is pushed by
digest only while it is a draft. When Release (publish final) publishes it, the tag job adds
`X.Y.Z` to the recorded digest. Version tags are never moved by this workflow: `registry.mjs tag`
refuses a tag that already names other bytes and reads the tag back after writing it, and
Release (server image) runs for one version one at a time. That is a check-then-PUT, not an
atomic guarantee of the registry: GHCR has no tag lock this workflow sets, so another writer with
write access to the package could still move a tag between the check and the PUT, or later.
Treat a version tag as a convenience: the index digest in the release record is what the
signature and attestations name, and what to pin and verify.

**Floating tags (#1866)** follow the server rings. When Desktop feed (promote) takes the server
channel's `stable` ring to 100% for a version, its `image-tags` job dispatches Release (image
tags) (`release-image-tags.yml`, `packages: write`, from `main`) with its own run id as
`promotion`. The dispatch authorizes nothing by itself: that workflow proves the promotion run
(Desktop feed (promote) from `main`, run name `server RING VERSION 100%`, `promote` job
successful), proves the published release's record with `release-image.sh check`, and then,
at each registry write (after the registry reads that prepare it, immediately before the
request that moves the tag, and again before any retry of that request), reads the live
`rings.json` again with the feed's read-only key (`feed-reader` environment, as the watchdog
does). It writes only while the server ring still offers exactly that version to everyone and
the servers' stop switch is off, and refuses while the feed is paused. The check is just in
time, not a transaction across the feed and the registry: a ring change that lands between the
last read and the registry applying that one request is not seen, and the tag then stays until
the ring's next promotion moves it forward. It moves `latest` and `X.Y` (finals only) to the
recorded index; `preview` at 100% moves `preview`. `tools/docker/floating-tags.mjs` also
refuses a move to an older version or to other bytes for the same version, so the run fails
and no tag moves. A partial rollout, a halt, a ring that has moved on since the dispatch or the
`internal` ring moves nothing. To retry a failed move, dispatch Release (image tags) with the
ring, version and the same promotion run id (`dry_run` says what would move).

**Optional while it incubates.** A release has the complete recorded image or none, like the
Windows and linux-arm64 bundles. Release (publish final) publishes a final without an image
record. It refuses a final whose record is malformed, duplicated or not proven by its receipt
(`release-attach.sh publish` runs `release-image.sh check`), and a final whose recorded image
has not passed [acceptance](#acceptance-of-the-server-image-incubating-1869) on both
architectures. It becomes required for finals once acceptance has passed on two consecutive
releases (the graduation rule below). A record is written only
while a final is a draft. An image that arrives after the final is published is not recorded,
and the next release carries one.

**Recovery.** A run stopped before its record leaves untagged images and nothing recorded. The
reconcile dispatches it again; the rebuild from the same signed bundles is reproducible, and
the new run records its own index. A rerun of a recorded release changes nothing: `target`
answers `tag` or nothing. Dry runs (`dry_run: true`) build and test but push, sign and record
nothing.

**Retention (#1867).** GHCR retention (`ghcr-retention.yml`) plans weekly from `main` and
reports; it never deletes on a schedule. Deleting is an explicitly approved maintenance action: a
maintainer reads the latest plan in the run summary (or its `ghcr-retention-plan` artifact) and
dispatches GHCR retention from `main` with `delete` set. A dispatch without `delete` only plans,
like the scheduled run. Its `plan` job reads every package version, each version's manifest and
every release's image record, drafts included. `tools/docker/ghcr-retention.mjs` then chooses:

- untagged images older than 14 days that no record names (stopped runs, reruns);
- an rc's image once release `vX.Y.Z` has been published for 30 days, except the line's last rc.

It never chooses a final, a floating tag's target, any other tag, or anything a record names
(other than those rcs). An image is deleted with its per-architecture manifests, signatures and
attestations: referrers first, never one alone, and never anything a kept image uses. The listing
and the plan are kept as an artifact, and the summary lists the plan. The `delete` job (the only
one with `packages: write`) runs only on that dispatch (its `if` and a guard in its step both
require `workflow_dispatch` with `delete`), and waits in the `release-draft-writes` queue.

What the queue covers: it is a GitHub Actions concurrency group, so it serializes only the jobs
in this repository that name it. Those are the image record writer (Release (server image)
`record`), the image's acceptance writers (Release (accept image) `record` and `drop-image`,
#1869), the image tag writers (Release (server image) `tag`, Release (image tags) `move`) and the
other jobs that rewrite a release's notes (`tools/test/release-upgrade-check.test.js` lists every member);
none of them runs during the delete window. What it does not cover: Release (server image)
`push`, `sign` and `attest`, which push images, signatures and attestations by digest outside
the queue; any other workflow or repository; a person or token writing to the package or to a
release's notes through the web UI or the API; and GitHub itself. That is why deleting stays a
dispatched maintenance action until every such writer is inside one enforced boundary.

Inside the queue, before deleting anything, the job reads the package, every manifest and every
release again and plans afresh once: if any planned version would no longer be deleted (a new
draft's record, a new kept index or signature holding it, a new tag), it deletes nothing and
fails; the next run plans from the new state. It then re-reads each version immediately before
its delete, stops at the first change or failure, and lists what it deleted. That per-version
re-read sees the version's own tags only, not a new reference elsewhere in the graph after the
whole-plan recheck (a writer outside the queue, above). The record job checks, in the same queue, that the index it records is
still in the registry, so a rerun whose bytes retention deleted fails before recording and the
reconcile builds it again. A report-only run chooses exactly what a deleting run would for the
same listing.

**Verifying an image.** The signer identity is pinned in `tools/deploy/orrery-release.py`
(`IMAGE_SIGNER`, beside `BUNDLE_SIGNER`) and here:

```sh
cosign verify ghcr.io/cschadewitz/orrery-server@sha256:… \
  --certificate-identity https://github.com/cschadewitz/Orrery/.github/workflows/release-image.yml@refs/heads/main \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
gh attestation verify oci://ghcr.io/cschadewitz/orrery-server@sha256:… --repo cschadewitz/Orrery
gh attestation verify oci://ghcr.io/cschadewitz/orrery-server@sha256:… --repo cschadewitz/Orrery \
  --predicate-type https://spdx.dev/Document/v2.3
```

Renaming `release-image.yml` changes the identity. Make it a reviewed change to the workflow,
`IMAGE_SIGNER` and this page together.

### Acceptance of the server image (incubating, #1869)

A final's recorded image is accepted on its exact recorded digest before the final is
published, the way its arm64 installer is (`release-accept-arm64.yml`), with nobody involved.

**Release (accept image)** (`release-accept-image.yml`) is dispatched from `main` by Release
(server image)'s `accept` job right after it records a final draft's image, and runs every 6
hours on its own schedule, so a missed or failed dispatch is retried. It picks the oldest final
draft whose recorded image has no acceptance record and no drop decision
(`tools/deploy/release-image-accept.sh select`), and the **upgrade baseline**: the newest
published final older than it that has an image, whose own acceptance must verify (when no older
final has an image the acceptance is a fresh one; a baseline that does not verify stops the run
rather than falling back to fresh). Then, on fresh GitHub-hosted `ubuntu-24.04` and
`ubuntu-24.04-arm` runners, each with no registry credential:

1. it pulls the image anonymously by the recorded index digest (and the baseline's), and runs
   the documented `cosign verify` and both `gh attestation verify` commands above on each;
2. `tools/docker/accept-image.sh` runs the user guide's commands (Orrery-Docs, "Run Orrery in
   Docker") with the release commit's own `docker/server` compose files: the hardened
   `compose.yaml` with the Caddy sidecar (a throwaway test CA for `orrery.test` on a local port)
   and, on these AppArmor hosts, `compose.apparmor.yaml`. The container must be healthy and
   publish no port; `orrery demo` (the scripted agent) must run; a client credential issued with
   `docker exec orrery orrery auth issue … | tail -n 1` must get `hello` and `runs.list` through
   the HTTPS route, and no credential a 401;
3. with a baseline, it first runs the baseline's image with the baseline's own compose files on
   fresh volumes, issues a credential and keeps a demo workspace, then starts the new image on
   the same volumes. If the daemon refuses with `CARRYOVER_REQUIRED`, it runs the guide's
   `orrery store carry-forward` once, which must leave a backup in `format-backups/`. The
   earlier credential must still answer through the HTTPS route and the demo's run must still be
   listed;
4. it checks the older image against the newer store: when the store format changed, the
   baseline's `orrery store format` must refuse it and its daemon must not start, with the
   store's files unchanged; when the format is the same, it must open it in place.

Only then does the `record` job keep the evidence, `image-acceptance-evidence` (release id,
version, commit, image and index digest, each architecture's manifest digest and what it
checked, and the baseline's version, commit and digest; 90 days, the longest GitHub keeps an
artifact of this repository), and write `<!-- orrery-image-accepted: RUN sha256:INDEX from
BASELINE -->` into the draft's notes through the `release-draft-writes` queue. BASELINE is the
upgrade baseline the run exercised, `vX.Y.Z SHA sha256:DIGEST`, or `fresh` when no earlier final
had an image; the job first checks it is still the current baseline and writes nothing if not.
Its job name is the **receipt**: `image acceptance receipt: release ID vX.Y.Z SHA sha256:R`,
R the SHA-256 of `orrery-image-acceptance/1 release=ID version=X.Y.Z sha=SHA
index=sha256:INDEX baseline=BASELINE`.

**Release (publish final)** (`release-attach.sh publish`) then requires, for a final with an
image record, either that receipt (`release-image-accept.sh check`: one acceptance record for
exactly the recorded index, pointing at a successful Release (accept image) run on `main` of
this repository whose receipt job names this release, version, commit, digest and baseline), or
the drop decision. The baseline must also still be the current one: if a prior final became
eligible after the acceptance ran (its image was recorded and accepted later), the acceptance is
stale and the gate refuses it. That is retryable, never a silent pass: `select` picks the draft
again, so the next scheduled Release (accept image) run (or a dispatch with the `release_id`)
accepts it as an upgrade from the new baseline and replaces the stale record; then publish
again. A failed acceptance holds the final as a draft. To go on, fix the cause, let a
new image be recorded (or the same one accepted on a rerun: dispatch Release (accept image) with
the `release_id`), or dispatch it with `drop_image` and the `release_id`. That writes
`<!-- orrery-image-dropped -->` into the draft's notes and removes nothing else: the final
publishes without an image, and Release (server image) never tags it. `drop_image` exists only
while the image is optional.

**Graduation.** Once two consecutive finals have published with an accepted image, one pull
request makes the image required for finals (publish refuses a final from the image's line
without an accepted image, and `drop_image` goes) and adds "Release (accept image) passed" to
the checklist in [Publishing a final](#publishing-a-final).

On pull requests that change it, and on pushes to the combined tree (`feature/docker-images`,
`claude/docker-integration-*`), the workflow's `self-test` job builds an image from the checkout
(unsigned, never pushed) and runs `accept-image.sh` against it as an upgrade from itself, natively
on linux/amd64 and linux/arm64. On a pull request stacked on a branch without the proxy socket
(#1863) it says so and skips; on the combined tree it fails without it, so a green run there is
the integrated evidence that the guide's Compose and HTTPS path works on both architectures.

## The artifacts

Two from `desktop.yml`, both from the merge commit that gets tagged, so their protocol
versions agree by construction rather than by anyone checking:

| Artifact | What it is | Files on the release |
| --- | --- | --- |
| **daemon** | The CLI, bundled to one ESM file. No Electron. | `orrery-daemon-X.Y.Z.mjs` |
| **desktop** | The Electron app, with that same daemon build inside it. | `.deb`, `.AppImage`, `.tar.gz`, `.dmg`, `.zip`, `.exe` |

A release from the 0.8 line on also carries the headless server bundles:
`orrery-server-X.Y.Z-linux-x64.tar.xz`, from 0.9 and optional while it incubates
`orrery-server-X.Y.Z-win-x64.zip`, and from 0.10 and optional while it incubates
`orrery-server-X.Y.Z-linux-arm64.tar.xz`, each with its manifest and signature. Separate
workflows build and attach them (`release-server-bundle.yml` both Linux bundles,
`release-server-bundle-windows.yml`); see [The server bundle](#the-server-bundle).

`.github/workflows/desktop.yml` builds the daemon and desktop artifacts on `macos-latest`,
`windows-latest` and a Linux runner that `tools/linux-runner.js` picks: GitHub-hosted
`ubuntu-24.04`, or the self-hosted label when one is idle. The Linux leg is GitHub-hosted for
now ([CI runners](ci-runners.md)). `release-publish.yml` calls `desktop.yml` as a reusable
workflow against the merge commit and attaches what comes out; a platform runner failing
therefore means no tag, which is the right way round, since a release page with two of three
installers is not something a later run can fix. The workflow also runs on `workflow_dispatch`; it no longer starts
on pull requests. Manually dispatch it when packaging needs verification before release.
It is deliberately not part of `ci.yml`, which sets
`ELECTRON_SKIP_BINARY_DOWNLOAD=1` and never launches the app.

Architectures: x64 and arm64 everywhere, except the Linux `AppImage`, which is x64 only —
building an arm64 one on an x64 runner needs an arm64 `appimagetool` to run there. arm64
Linux gets the `tar.gz`, which is the same tree without the single-file wrapper.

On Linux the `.deb` (x64 and arm64) is the supported install, and the one to point testers
at: Ubuntu 24.04 and later restrict the user namespaces Chromium's sandbox needs, and only
the package's root install script can load the AppArmor profile that lets
`/opt/Orrery/orrery-desktop` make them. The Linux executable, package, command and desktop entry
are all `orrery-desktop`, never the bare product name:
plain `orca` is Ubuntu Desktop's GNOME screen reader. <!-- rename-keep: the screen reader's name -->
The archive and the AppImage abort before their first window there (#853).
[INSTALL-LINUX.md](INSTALL-LINUX.md) has the install, the reason and what CI checks.

### The daemon inside the desktop artifact

`packages/app/scripts/build-daemon.js` bundles the *built* CLI (`packages/cli/dist/main.js`)
into `packages/app/dist/daemon/orrery-daemon.mjs` with esbuild: one file, every workspace
package and every dependency inlined, no `node_modules` beside it. electron-builder copies
it into the app's resources as `extraResources`, which means beside `app.asar` rather than
inside it — a file inside an asar archive is not a real file to the operating system, and
this one has to be spawned.

The standalone daemon requires Node.js 24 or newer, matching the root `engines`
and esbuild target. The packaged app spawns it with `process.execPath` and
`ELECTRON_RUN_AS_NODE=1`, using Electron's bundled Node rather than a system install.
The Electron version is pinned in `packages/app/package.json`; its embedded Node meets
that floor.

It is spawned, not imported. `packages/app` may only import `@orrery/protocol` and
`@orrery/design` from the workspace (ADR 0008), and the daemon's dependency graph — the
engine, the stores, the agents — is exactly what that boundary exists to keep out. A
subprocess is also what makes "attach to a daemon somewhere else" a case rather than a
rewrite.

`packages/app/src/main/daemon-process.ts` is the whole of it, and it is Electron-free so
that it has a plain test. On launch the app picks a daemon in this order:

1. **`ORRERY_DAEMON_URL`**, if set. Someone who has pointed the app at a daemon has said what
   they want, and starting a second one beside it would only confuse which store is on
   screen.
2. **The bundled daemon**, if the app is packaged. It is started on a port the OS says is
   free, on loopback, and the app waits for it to answer `hello` before the first read goes
   out. A free port can be taken before the daemon binds it, so a failed start is retried on
   a fresh one; a daemon that dies or never answers surfaces as an error carrying its own
   output rather than as a hung window.
3. **`http://127.0.0.1:6722`**, the default `orrery serve`. This is the development case, and
   it is also where a packaged app lands when its bundled daemon refuses to start *on
   launch*: the window still opens, on a status bar that reads disconnected, because a
   desktop app that will not open is a worse failure than one that shows you it has no
   daemon. **This step is for the launch only (#269).** A daemon that will not start over a
   store somebody chose in **File ▸ Open a store…** is a failed open, and nothing is fallen
   back to: any daemon answering on the default port is serving a different store, and
   showing its runs under a banner naming the chosen path as read-only is worse than showing
   nothing. The app stays disconnected, with the path and the reason on the console.

The daemon is stopped on `will-quit` — `SIGTERM`, then `SIGKILL` if that is ignored — so it
cannot outlive the window that started it.

**The workspace it serves is `ORRERY_WORKSPACE` or a verified first-run selection.** Without
either (and without `ORRERY_DAEMON_URL` or a saved endpoint) a packaged app starts no daemon and
opens disconnected for setup (`src/main/index.ts`). Choosing a store from inside the app landed
with #164 — **File ▸ Open a store…** stops that daemon and starts one over the chosen workspace
with `--read-only`, which is an argument to the same spawn module rather than a second
mechanism. The Desktop workflow's packaged-app check sets a disposable `ORRERY_WORKSPACE` for
this reason.

### Approved application identity and existing installations

The macOS bundle ID is **`com.schadewitz.orrery`** and the approved Apple Team ID is
**`Q2FP9UY5T4`**. The bundle ID is the default `appId` in
`packages/app/electron-builder.yml`. The Team ID is public release configuration for
future signing verification; recording it does not provision credentials, select a
certificate, prove membership or activate signing/notarisation. `mac.identity: null`
and `mac.notarize: false` remain in effect.

How it got here:

- **2026-10-03.** The owner approved the bundle ID `com.schadewitz.orca` and the Team ID, <!-- rename-keep: the bundle ID before the rename -->
  replacing `dev.orca.desktop` as the default app ID on macOS and Linux. Windows kept <!-- rename-keep: the original app ID -->
  `dev.orca.desktop` as an explicit override. <!-- rename-keep: Windows still uses this app ID -->
- **2026-12-05, the 0.9 rename (#1722).** The bundle ID moved to `com.schadewitz.orrery`, the
  product name became `Orrery` (so the app is `Orrery.app` and the artifact filenames start
  `Orrery-`), and the Linux package `orca-desktop` became `orrery-desktop`. The Windows app ID <!-- rename-keep: the v0.8 package name -->
  did not change.

| Surface | Identity now |
| --- | --- |
| macOS | `CFBundleIdentifier` is `com.schadewitz.orrery`; builder-derived helper bundle IDs follow it. The app is `Orrery.app`. OS permissions, notification identity and Keychain access must be checked as a new identity, not assumed to transfer from an earlier bundle ID. |
| Windows | Explicit `win.appId: dev.orca.desktop` preserves the existing NSIS identity across the rename. The locked builder derives the installer GUID from that ID and uses the ID for shortcut AppUserModelID. Install/uninstall registration and the update path stay stable. A Windows ID migration is deferred to a separate product decision; do not remove this override as cleanup. |
| Linux | Package, executable and desktop entry are `orrery-desktop`, installed to `/opt/Orrery`; the `.deb` declares `Replaces` and `Conflicts: orca-desktop`, so it replaces the v0.8 package on upgrade. Up to v0.8: for #853 the executable and desktop entry became `orca-desktop` (was `orca`, which is the GNOME screen reader's package and command on Ubuntu Desktop), and the `.deb` installed to `/opt/ORCA` as package `orca-desktop`. This is not a Debian service/store migration. <!-- rename-keep: v0.8 history, and the screen reader's name --> |
| Application data | Package name `@orrery/app`, product name `Orrery`. Electron's default `userData` folder is named after the product name, so the rename moved it. On the first launch under the new name the app copies preferences, remote daemon profiles and the first-run selection from the old folder once (`packages/app/src/main/legacy-user-data.ts`) and leaves the old folder in place. The workspace's `.orrery` store directory and the other old-name reads are in [Renaming from ORCA](UPDATING.md#renaming-from-orca). <!-- rename-keep: section title and anchor --> |
| Updates | Windows remains on its existing NSIS identity and `latest-ARCH` feed channels. macOS and Linux automatic updating is outside the feed ([The update feed](UPDATING.md#the-update-feed)). |

For existing Mac installations, app-name/path continuity is **not** proof of identity
continuity. Before distributing a replacement, validate old-to-new install, notifications,
`orrery://` handling, OS permissions and access to `admission-intents.enc` through the
existing OS Keychain on a native Mac. Electron documents that [safeStorage depends on Keychain access and consistent
code signing](https://www.electronjs.org/docs/latest/api/safe-storage); the app already
refuses submission when saved intents cannot be decrypted/verified. Do not delete the
journal or reset the keychain to bypass that refusal. If access cannot be retained, the
upgrade/recovery owner must decide and validate recovery before that migration proceeds.
This configuration change implements no migration or cleanup and makes no native upgrade
acceptance claim. The dated preparation source audits retain the old ID as historical fact.

The compatibility exception follows the builder's [NSIS identity contract](https://www.electron.build/v26/docs/nsis/).
Focused tests resolve IDs and names with the locked builder and compare Linux desktop
entries; they do not substitute for running old and new installers on native systems.

### Signing and notarisation

The ordinary builds from `desktop.yml` and the release job are **unsigned** on every
platform. Windows finals are signed in a separate lane (`windows-signed.yml`) and only that
signed installer is released; macOS signing and notarisation are not done yet, and stay
written here until they are.

- **macOS** shows "Orrery is damaged and can't be opened" or a Gatekeeper refusal, because an
  unsigned app that arrived with a quarantine attribute cannot be opened by double-clicking
  it at all. The way past it today is `xattr -dr com.apple.quarantine /Applications/Orrery.app`,
  which is not something to ask of anyone who is not already a contributor.

  Signing needs an Apple Developer Program membership and, as repository secrets: a
  Developer ID Application certificate exported as base64 `.p12` in **`APPLE_CERTIFICATE_P12`**
  with its passphrase in **`APPLE_CERTIFICATE_PASSWORD`**, and the approved team
  **`Q2FP9UY5T4`** in **`APPLE_TEAM_ID`**. The approved bundle ID is **`com.schadewitz.orrery`**.
  Notarisation needs an App Store Connect API key — **`APPLE_API_KEY_ID`**,
  **`APPLE_API_ISSUER`** and the `.p8` itself in **`APPLE_API_KEY`** — or, the older way, an
  Apple ID in **`APPLE_ID`** with an app-specific password in **`APPLE_APP_SPECIFIC_PASSWORD`**.
  With those present, `mac.identity` and `mac.notarize` in `packages/app/electron-builder.yml`
  come off `null`/`false` and the workflow gains a keychain step.

- **iPhone (TestFlight)**: the companion app is not part of a release. `ios-testflight.yml`
  signs and uploads it to TestFlight for internal testers with the same four names
  (**`APPLE_TEAM_ID`**, **`APPLE_API_KEY_ID`**, **`APPLE_API_ISSUER`**, **`APPLE_API_KEY`**),
  held as secrets of the `ios-testflight` environment and not of the repository. The one-time
  owner steps are in [apps/ios/README.md](../apps/ios/README.md#testflight).

- **Windows**: the NSIS installers the ordinary release job and `desktop.yml` build are
  unsigned CI output and are never a final's download. The supported installer for a final
  is the one `windows-signed.yml` signs for the release commit, attached to the draft before
  publication ([Publishing a final](#publishing-a-final)). A valid signature authenticates
  the publisher but does not guarantee SmartScreen reputation or bypass enterprise policy.

  The [Windows signing runbook](windows-signing-runbook.md) covers publisher choice,
  Azure Artifact Signing eligibility/cost, owner-led enrollment, least-privilege OIDC CI,
  builder 26 compatibility, timestamps, updater publisher matching and native acceptance.
  A publicly trusted CA's cloud/HSM offering is an alternative if Azure is unsuitable;
  self-signed/internal certificates do not establish public publisher trust.

- **Linux** has nothing to sign against. An AppImage can carry a detached GPG signature, and
  almost nothing verifies one; it is not on the list.

Release notes say which downloads are signed and supported; a prerelease's page carries
unsigned CI output and its notes must say not to install that output.

## Release lines

A release ships what was chosen for it, not whatever `main` holds. `main` is where all work
merges, including the next minor's and unscheduled work; each minor gets a long-lived,
protected **line branch** `release/X.Y`, and every release of that minor, its `.0` and the
`.0`'s candidates included, is cut from that branch.

**One lane per version** (`tools/release-lane.js`, used by prepare, publish, signing and the
server bundle alike):

| Version | Only lane |
| --- | --- |
| `X.Y.0` and its candidates (`X.Y.0-rc.N`) | `release/X.Y`, cut from `main` when the first of them is prepared |
| `X.Y.Z`, Z > 0, and its candidates | `release/X.Y`, and only while it is protected |

A release commit that is not on its line is refused.

**The cut.** Preparing a new minor's first candidate (or its `.0`, if it has none) creates
`release/X.Y` from `main`'s head and opens the release pull request against it; the
`release/0.*` ruleset protects the new branch from its first push. From that moment `main`
takes the next minor's work, and no merge to `main` changes what `X.Y.0` ships, stales a
signing source or needs anyone to hold. A fix that the candidate needs merges to `main` first
and is then cherry-picked into the line, as for a patch. Until `vX.Y.0` is tagged the line is
**stabilizing**: the guard accepts issues in the `X.Y.0` milestone (with the `release:minor`
or `release:major` label they ship with) as well as patch milestones. Once the `.0` is tagged,
only patch milestones count.

**Candidate to final.** The same `X.Y.0` milestone, reopened and closed again, prepares the
next candidate (pin `Release: vX.Y.0-rc.N`) or the final. The final needs no pin: a candidate
is finalized by its own bump, so `0.9.0-rc.1` with `release:minor` labels gives `0.9.0`, from the
existing line, whether the milestone's title is `0.9.0` or another version (or it carries a pin) and whether or not
`main` has recorded the candidate yet. Prepare decides the version, the line and any cut first
(`tools/release-plan.js`), and pushes nothing until that passes. It refuses to cut a new minor
while an older minor's line is still stabilizing (cut, with no `.0` tagged), so a milestone
closed early cannot cut `0.10` from a `main` that already holds work the `0.9.0` final does not.
A **Release (prepare)** dispatch with `dry_run` reports that decision for any milestone, open
or closed, and writes nothing. A line counts as protected
when the rules API reports, for that branch, a pull request requirement, no force pushes, no
deletion, both `check (node 24)` and `release line check` as required checks that only GitHub
Actions may satisfy, and branches kept up to date before merging; prepare, publish and signing all check that before they open, build or sign anything from a line.
Dry runs are unchanged: they rehearse any ref and never tag, sign or feed.

| Branch | Holds | Who merges into it |
| --- | --- | --- |
| `main` | everything, including the next minor's work | feature and fix pull requests |
| `release/X.Y` | the `X.Y` line: its patches only | fix and backport pull requests, and the line's release pull requests |

**Getting a fix onto a line.** Merge the fix to `main` as usual with a `backport:X.Y` label
(before or after the merge). **Backport** (`backport.yml`, `tools/backport.js`) cherry-picks the
pull request's complete change (its merge commit, its squash commit, or every commit of a
rebase merge, matched against the pull request's own diff) onto `release/X.Y` in the branch `backport/<pr>-X.Y` and opens a pull request into
the line named `[X.Y] <title>`, whose description says `Backport of #PR` and repeats the
original's `Fixes #N` lines, and asks Cal to review it. The issue must be in a milestone of
that line (`0.7.1`, or `X.Y.0` while the line is stabilizing), so the release line guard passes
it. A cherry-pick that does not apply opens nothing: the original pull request gets a comment
listing the conflicting files and the `backport-conflict` label, and its owner cherry-picks by
hand into a pull request with the same description. The same happens when the complete change
cannot be established, and when a `backport/<pr>-X.Y` branch exists without a pull request but
is not exactly the expected picks; a branch that is gets its pull request opened on the rerun. A fix for code that only exists on the
line goes straight to the line the same way.

**What keeps minor work off a line.** Two gates, both automatic:

- **Release line guard** (`release-line-guard.yml`, `tools/release-line-guard.js`), required
  on every pull request into `release/X.Y`. An ordinary pull request must name at least one
  issue, every issue in an `X.Y.Z` patch milestone of that line, none labelled
  `release:minor` or `release:major` (nor the pull request itself). A pull request with the
  `release` label or a `release/vX.Y.Z` head is instead checked as a release preparation: both
  label and head, from this repository, a version whose lane is this line, and a diff of only
  the `package.json` version, `CHANGELOG.md`, and deleted fragments. It runs as
  `pull_request_target`, so its rules always come from `main`; it reads the pull request
  through the API and runs none of its code.
- **Release (prepare)** refuses a patch milestone that holds a `release:minor` or
  `release:major` issue, and one whose title names a version the labels do not produce.

**Cutting a patch.** Close its milestone (title `X.Y.Z`, or a `Release: vX.Y.Z` pin). Prepare
checks out `release/X.Y` (creating it from the newest `vX.Y.*` final tag if it does not exist
yet, then requiring it to be protected), renders the fragments on that branch only, and opens
the release pull request against it. Merging that pull request runs **Release (publish)**,
which first checks, with `main`'s copy of `release-lane.js`:

- the commit is on its version's lane (and the line is protected);
- for a merged release pull request, on either lane: head `release/vV` from this repository
  into V's lane, `package.json` saying V at both the reviewed head and the merge commit, and
  the merge commit's tree equal to that head's tree (keep the branch up to date before
  merging);
- on a line, also: the newest release line check recorded for this pull request into this
  line, on that exact head, passed, posted by GitHub Actions from `main`'s
  `release-line-guard.yml` on a `pull_request_target` event. GitHub leaves `pull_requests` empty on
  those runs, and a run's title is the pull request's own, so a result is tied to its pull
  request by the receipt the guard writes on its own check run before judging (a
  `release line receipt v1` notice naming the pull request, line and head). A run without one,
  such as any from before the receipt, never counts, and if the newest attempt by main's guard on that head left none (it failed or was cancelled first), the result is inconclusive rather than an older pass. `node tools/release-lane.js guard-evidence
  <pr> <base> <head>` runs the same lookup without publishing anything. An older pass does not outlive a
  later failure, and a check run with the right name from anywhere else does not count.

A final then goes through the same draft, signing, acceptance, upgrade check and publish-final
chain ([Publishing a final](#publishing-a-final)). **Windows signed (spike)** compares a patch's
source with the head of its protected line instead of `main`; its workflow, signing identity
and environment are `main`'s as before. A line that moved past the release commit outside
notes, docs and tests refuses it, exactly as `main` moving does.

**Back on `main`.** A line's release pull request never merges into `main`, so once a line
release is really published, **Release (sync main)** (`release-sync-main.yml`) records it there:
publish-final dispatches it after publishing a final, and Release (publish) after publishing a
line candidate. It reads the release back by tag (and id), refuses a draft or anything not
published, and requires the tag's exact commit to be on the version's protected line, so a
final that only reached its draft, or whose acceptance failed, leaves `main` alone. It then
opens one pull request on `main`, `changelog: record vX.Y.Z` from the branch
`release-sync/vX.Y.Z`, that adds the release's CHANGELOG section (`node tools/release.js sync`)
and deletes the fragments the release commit consumed, each only where `main`'s copy is
byte-identical to the released one; a differing copy is kept and named. The release commit is the
one that added the version's section: when the tag sits on a later fix-forward commit, the sync walks
back to it. A candidate consumes no fragments, so its pull request deletes none and says so. It refuses to touch
anything else, and stops there: the pull request waits for `main`'s normal review and checks,
and nothing merges it automatically. A rerun never pushes over that branch: the same change (even
on a newer `main`) is reused with its pull request, and an edit or a different change stops the
run with nothing changed. Publish-final hands over to the feed first; the notes handover runs
whether or not that worked, so neither can suppress the other. `main`'s
`package.json` keeps the last minor it released, so the next minor is still computed from it:
for a new minor, or a candidate of it, the same pull request raises `main`'s `package.json`
version to the released one when `main` is behind (a patch never changes it).

**The server bundle on a line.** From 0.8 on a release must carry the signed server bundle.
It is still built and signed by `main`'s `release-server-bundle.yml` (its signing identity is
that file on `main`), from the release commit, which must be on the version's protected line.

**Which workflow copy runs.** Merging a line's release pull request runs the line branch's
own `release-publish.yml` (a `pull_request` event uses the base branch's files); its lane checks
read `main`'s `release-lane.js` regardless. Everything dispatched afterwards (signing, attach,
acceptance, upgrade check, publish-final, feed) runs `main`'s workflows.

**Starting a line that predates this, in order** (0.7 was the first; no step bypasses a
required check):

1. Merge release-line support to `main`, so the guard and `release-lane.js` exist there.
2. Create `release/X.Y` at the commit the line should start from, and turn on the ruleset
   below. From here nothing reaches the line without CI and the guard.
3. Open a pull request into the line that copies the release-line tooling from `main` (it
   names a tracking issue in an `X.Y.Z` milestone, so the guard passes it). Its CI runs from
   the pull request's own `ci.yml`, which includes the line.
4. Rehearse with a **Release (publish)** dry run of the release pull request's head, then
   retarget that pull request to the line, update its branch, and merge it.

### A patch of an older line

A line can still be patched after a newer minor is Latest: `0.9.2` while `0.10.0` is Latest
(#1817). Cut, stage, sign, accept and publish it exactly like any other patch; there is no switch
to set. What differs follows from the versions alone (`plan_publish` in
`tools/deploy/release-attach.sh`):

| | A version newer than Latest | A patch of an older line |
| --- | --- | --- |
| Upgrade check (step 5) installs it over | the current Latest | the line's newest published final (`0.9.1`) |
| Publishing | makes it Latest | leaves Latest as it is, and checks that it did |
| Feed | internal ring offers it | stored, not offered where internal already has a newer version |
| `CHANGELOG.md` on `main` | recorded | recorded below the newer minor's sections |

- **Refused:** a version not newer than its line's newest final, a version of Latest's own line
  that is not newer than Latest, and a line with no published final.
- **Rehearse the decision** for any version, before or without a draft. It reads the published
  releases and writes nothing:

  ```sh
  REPO=cschadewitz/Orrery bash tools/deploy/release-attach.sh publish-plan 0.9.2
  # latest=0.10.0  from=0.9.1  make_latest=false (one per line)
  ```

- **Order does not matter.** If `0.10.0` is published while the `0.9.2` draft waits, its upgrade
  check from `0.9.1` still counts.
- **Rings.** Rings never move backwards, so a ring already on `0.10.0` never gets `0.9.2`. A ring
  still on `0.9.1` can be given it with **Desktop feed (promote)**, servers first as always.
- **Not checked:** upgrading from the new older-line patch to the current Latest. The check covers
  the line's own upgrade only.

**What the repository needs once.** A ruleset on `release/0.*` (and `release/1.*` when there is
one), not on the `release/vX.Y.Z` pull request heads: pull requests only, no force pushes or
deletion, the `check (node 24)` and `release line check` status checks required with GitHub
Actions as their source (not "any source"), and branches kept up to date before merging. And a GitHub App with contents and pull-requests write,
installed on this repository, with its id in the variable `ORRERY_RELEASE_APP_ID` and its private
key in the secret `ORCA_RELEASE_APP_PRIVATE_KEY`, both in a `release-bot` environment whose <!-- rename-keep: Actions secret name -->
deployment branches are `main` only (so no other branch's workflow can read the key): prepare opens release pull requests, and
the sync its notes pull requests, with it, so CI and the guard run on them. Without it those
pull requests get no checks, and a line that requires them cannot merge a release.

## Changelog fragments

`CHANGELOG.md` is rendered, not edited. Its `## Unreleased` section holds a pointer, and
the entries waiting for the next release are files in `changelog.d/`:

```
changelog.d/152-runs-surface.added.md
changelog.d/198-preload-cjs.changed.md
changelog.d/101-leases.store.md
```

`<section>` is `store`, `added`, `changed` or `fixed`, and is the heading the file renders
under; `<issue>` is what the entries are ordered by. The body is the entry verbatim —
bullets with their area prefix, or prose for `store`. Two entries mean two files.

A rendered section is grouped twice: by change type, which is the `<section>`, and inside
that by change target, which is the bullet's area prefix, rendered as `#### app` with the
prefix lifted out of the bullet into the heading. A wave-sized release is fifty bullets
under four headings otherwise, and it is the release pull request — whose body is the
section verbatim — that has to be reviewed that way. Targets render alphabetically, entries
inside one keep their issue order, and a bullet with no prefix renders ungrouped above the
headings, which is how `store` prose comes out as it always has. `changelog.d/README.md`
says what that asks of a fragment.

The point is that a pull request creates a file instead of editing a shared list, so two
pull requests in flight cannot conflict over the changelog — and a dropped fragment is a
missing file rather than a lost merge. `changelog.d/README.md` is the reference.

Fragments for work behind an incubating flag live in `changelog.d/incubating/<flag>/`, which
`prepare` does not read; `node tools/release.js promote <flag>` moves them up when the flag is
promoted (docs/WORKSTREAMS.md).

`prepare` renders the fragments into the dated section. For a final it deletes them, so the
deletions land in the `release: vX.Y.Z` pull request beside the section they became. A
candidate (`X.Y.Z-rc.N`) keeps them: each candidate's section shows everything since the last
final, and the final renders them all once more and consumes them, so no fragment has to be
re-added before a final. Nothing else
reads `changelog.d/`: `notes <version>` quotes the committed `CHANGELOG.md`, which is what
`release-publish.yml` publishes.

## Versioning

Semantic versioning, with one pre-1.0 rule: while the major version is `0`, a
`release:major` label bumps the **minor** version (`0.1.0` to `0.2.0`), the same as
`release:minor`. Under semver `0.x` promises nothing anyway, and reaching `1.0.0` should
be a decision rather than the side effect of a label.

To release a version the labels would not produce — `1.0.0`, or a release candidate — put
a line in the **milestone description**:

```
Release: v0.3.0-rc.1
```

That overrides the labels. A version with a prerelease suffix is published with
`--prerelease`, so it never becomes the repository's "latest".

### A final is its last candidate

A final release (`0.7.0`) should ship the code of its newest release candidate
(`v0.7.0-rc.N`) plus fixes someone chose on purpose, not whatever merged to `main` after the
candidate was tested. Land those fixes as cherry-picks or say why each one belongs. To make
drift visible, the release pull request for a final compares what the release is built
from (`packages/` with its manifests, `workflows/`, `templates/`, the lockfile and the root
build config and `.github/workflows/desktop.yml`, listed as `DRIFT_PATHS` in
`tools/release-pr-body.js`) with the newest
`v<version>-rc.*` tag and either says nothing changed or shows a warning with the
`git diff --stat` and a comparison link. If the comparison output is missing, the
workflow stops before pushing anything rather than reporting that nothing changed. This only works when candidates are released
through this workflow, so they carry tags. Learned from T3 Code, whose stable release
builds the exact commit its last nightly shipped (#863).

### What counts as breaking

Not the TypeScript API — nothing outside this repository imports it. Orrery's compatibility
surface is what lives on disk and what operators write by hand:

| Surface | Where |
| --- | --- |
| Event log and plan journal schema | `packages/store`, `packages/core/src/events` |
| Artifact index and artifact front matter | `packages/store`, `templates/` |
| Workflow and program YAML schema | `workflows/`, `packages/core/src/schemas.ts` |
| `orrery.config.yaml` schema | `packages/core/src/config.ts` |
| CLI command and flag names | `packages/cli` |
| Supported Node versions | `engines` in `package.json` |

Orrery is event-sourced, so a change to the first two can invalidate an existing `.orrery`
store — the failure mode most likely to bite someone who upgrades, and the one least
likely to be noticed in review. Every release therefore carries a **Store format** section
in the changelog — rendered from the `store` fragments, and saying "No change." when there
are none — and a store-format change is at least a minor bump pre-1.0. "No change." is a
claim the release makes on your behalf: write the fragment when it would be false.

Review `release-compatibility.json` with every store-format change. A changed epoch blocks
automatic Debian activation and recovery across that boundary; a binary-only rollback is
not a store migration. Runtime version, protocol, capabilities and store epoch are checked
before managed work is admitted.

Documentation under `docs/` describes `main`, not the last release. Link docs at the tag
(`/blob/vX.Y.Z/docs/...`) when a release note needs to point at them.

## Rehearsing a release (dry run)

Run **Release (publish)** from the Actions tab with **dry_run** ticked and a branch or
commit as **ref**. The ref must contain `efdaf863` (#862) or be newer: the App smoke
workflow's `linux-native` job is required for a rehearsal as for a release, and it installs
the ref's `.deb` and runs `pnpm run app:linux-native`, which older refs (including rc.2,
`c2e617af`) do not have, so a rehearsal of one fails there. The upgrade launch check is the
one step an older ref may lack; it reports not applicable. It runs every job a real release runs (the full check path, the desktop
artifacts, the smoke and type proof) and then runs a release's asset checks on the
artifacts as version `vX.Y.Z-dryrun.<run number>`, where `X.Y.Z` is the ref's
`package.json` version without its prerelease suffix. It creates no release and no draft,
so nothing is tagged, published or marked latest, no feed step runs, and there is nothing
to delete afterwards. The checked files stay in the run's `desktop-*` artifacts, and the
job summary lists them.

Dispatch it with the workflow from `main` (the "Use workflow from" box); the run refuses
any other. The rehearsed ref is untrusted: its code only ever runs in jobs with a read-only
token and no saved git credentials, and the smoke runs on GitHub-hosted runners, never the
self-hosted ones, without the runner health endpoint; the desktop and smoke jobs pick their
runners with `main`'s tooling, not the ref's. The assets are checked by a separate job,
with a read-only token, that checks out `main`'s workflow revision, validates the version and
commit, and treats the artifacts as data. A ref from before the upgrade launch check reports it as not applicable.

A real (non-dry-run) release refuses any commit that is not on its version's protected line,
and a manual one must also be dispatched with `main`'s workflow: its publish job runs the
released commit's own tooling with a write token, so that commit has to be reviewed. Any
commit on that line qualifies, so fixing forward after a failed publish still works.

Use it before merging a release pull request, or to try a risky change through the
release graph before it lands. A failure costs nothing, unlike a failed `release-publish`
after merge, which leaves a bump on the line with no tag. Dry runs before #950 left a
`vX.Y.Z-dryrun.N (dry run)` draft each; newer ones leave none. Learned from T3 Code's preview release train (#863).


A rehearsal skips the lane gate a real release applies, so it also reports what that gate
would say about the rehearsed ref (`release-lane.js rehearse`, `main`'s copy): accepted (on its
protected line), a preflight pass for a release pull request head up to date with its protected
line (ancestry and protection only: the merged pull request, its exact-head line check and the
same-tree requirement are checked at publication, not here), or refused with the reason. It never fails the rehearsal. Together with a **Release (prepare)**
`dry_run`, that rehearses a candidate-to-final path end to end without writing anything.
## Doing it by hand

The workflow is a wrapper around `tools/release.js`, which is offline and has no
dependencies:

```bash
node tools/release.js version --bump minor    # print the next version
node tools/release.js notes --unreleased      # print what changelog.d/ holds
node tools/release.js prepare 0.2.0           # bump package.json, render the fragments
node tools/release.js notes 0.2.0             # print that release's notes
```

`prepare` refuses to run when `changelog.d/` is empty — a release whose notes nobody wrote
is worse than no release — and when `## Unreleased` has picked up entries written by hand,
which its rewrite would otherwise throw away.

To release without closing a milestone, run **Release (prepare)** from the Actions tab
with a milestone number. To skip the automation entirely, do the three commands above,
merge the result, and `gh release create vX.Y.Z --notes-file <(node tools/release.js notes X.Y.Z) --generate-notes`.

## Repository settings this depends on

- **Settings → Actions → General → Workflow permissions**: "Allow GitHub Actions to create
  and approve pull requests" must be on, or `release-prepare.yml` cannot open its PR.
- **Labels**: `release`, `release:major`, `release:minor`, `release:patch`, `release:none`.
- The repository is public, so its releases are public too. The authenticated update feed is
  there for update delivery and ring control, not to hide builds; see
  [The update feed](UPDATING.md#the-update-feed).
- The release carries the daemon and desktop artifacts described above, built by
  `desktop.yml` on three platform runners. The `hello` handshake still carries the protocol
  version, because a desktop build will eventually attach to an older daemon on another
  machine — the bundling makes the two agree on the day of the release, not forever.
- **Windows signing** is live in `windows-signed.yml`. Its `sign` job runs in the protected
  `windows-signing` environment, which holds the secrets `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`
  and `AZURE_SUBSCRIPTION_ID` (for `azure/login` over OIDC; there is no client secret) and the
  variables `WINDOWS_SIGNING_ENDPOINT`, `WINDOWS_SIGNING_ACCOUNT`, `WINDOWS_SIGNING_PROFILE`
  and `WINDOWS_SIGNING_PUBLISHER_CN`. The repository variables `ORRERY_RELEASE_AUTO_SIGN` and
  `ORRERY_FEED_PUBLISHER_CN` drive the attach ([Publishing a final](#publishing-a-final)).
- **iPhone TestFlight** uploads run in the `ios-testflight` environment (deployment branch
  `main` only), which holds `APPLE_TEAM_ID`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER` and
  `APPLE_API_KEY` (a team key with the Admin role). The repository variable
  `IOS_TESTFLIGHT_AUTO_UPLOAD` set to `true` also uploads every validated push to `main`;
  unset, only a manual run from `main` uploads
  ([apps/ios/README.md](../apps/ios/README.md#testflight)). Without the secrets the upload skips.
- **The server image's package** (#1865), once, after Release (server image) first pushes
  `ghcr.io/cschadewitz/orrery-server`: in the package's settings (Packages →
  `orrery-server` → Package settings), set **Danger Zone → Change visibility** to *Public*, so
  that the verify jobs, the weekly scan and users can pull it anonymously. Under **Manage
  Actions access**, give this repository the *Admin* role. A package first pushed by this
  repository's workflow is linked to it with *Write*, which is enough to push, sign and tag.
  GHCR retention (#1867) deletes versions when dispatched with `delete`, and `GITHUB_TOKEN` may
  do that only with *Admin*; until then its delete job fails with an error naming this step and
  deletes nothing. Its scheduled runs only report and need no Admin. Until the
  package is public, the verify jobs stop with an error naming this step, and nothing is
  recorded. After the change, the next reconcile completes the release with no further action.
  Nothing in a run needs a person.
- **macOS signing** is still pending: the secret names are in
  [Signing and notarisation](#signing-and-notarisation) above. `desktop.yml` is called by
  `release-publish.yml`, so a reusable-workflow `secrets:` block is where they will have to be
  passed through.

### Release type proof

`release-publish.yml` calls `app-smoke.yml` with the release merge SHA. Publication depends
on both its Linux Electron smoke check and the Linux/macOS/Windows type-proof matrix. A
missing or changed baseline blocks tagging and leaves the report available for review; the
release workflow never updates snapshots. Follow the deliberate screenshot review procedure
in `docs/DEVELOPMENT.md` before retrying. The proof still uses the dev-only `#type` route;
this does not make that route part of the shipped renderer.

## v0.6.0 update distribution (historical)

v0.6.0 added architecture- and channel-specific Windows update metadata and an authenticated
HTTPS feed, so distribution no longer depended on the repository being public. That feed has
since been replaced: the feed is now the R2 Worker fed only from signed runs (#856), and a
final's Windows download is the signed installer (#865). [The update feed](UPDATING.md#the-update-feed)
describes how it works now.
