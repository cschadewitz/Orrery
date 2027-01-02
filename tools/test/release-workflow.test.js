/** Hold release verification to ci.yml's full path: build before tests, and the same strict checks. */
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { expect, it } from "vitest";

// Borrowed from the CLI, which already installs it, rather than added to the root manifest.
const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const workflow = (name) => parse(readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), "utf8"));

// The release's checks: hosted identity and authorization (`check`), then the test work (`verify`).
const publishJobs = workflow("release-publish.yml").jobs;
const release = [...publishJobs.check.steps, ...publishJobs.verify.steps];
const ciJobs = workflow("ci.yml").jobs;
const ci = ciJobs.runtime.steps;
const RETRY = "Retry admission acceptance (CLI and ACP)";
const position = (steps, run) => steps.findIndex((step) => step.run === run);
const named = (steps, name) => steps.find((step) => step.name === name);

it("builds before it tests, since production MCP acceptance launches the emitted entry points", () => {
  const build = position(release, "pnpm run build");
  expect(build).toBeGreaterThan(-1);
  for (const later of [
    position(release, "pnpm test"),
    release.findIndex((step) => step.name === RETRY),
    position(release, "node packages/cli/dist/main.js demo"),
  ])
    expect(later).toBeGreaterThan(build);
});

it("requires production MCP acceptance rather than letting it skip", () => {
  expect(release[position(release, "pnpm test")].env).toEqual({ ORRERY_MCP_REQUIRE_PRODUCTION: "1" });
});

it("runs every static check ci.yml's full path runs", () => {
  for (const run of ["pnpm run typecheck", "pnpm run design:check", "pnpm run format:check", "pnpm run lint"])
    expect(position(release, run), run).toBeGreaterThan(-1);
  // ci.yml's lint settings, single-threaded whatever the runner asks for.
  const statics = ciJobs.static.steps;
  expect(release[position(release, "pnpm run lint")].env).toEqual({
    ...statics[position(statics, "pnpm run lint")].env,
    ESLINT_CONCURRENCY: "off",
  });
});

it("bounds workers and runs the no-skip retry acceptance exactly as ci.yml does", () => {
  for (const name of ["Bound test workers", RETRY]) {
    const ours = named(release, name);
    const theirs = named(ci, name);
    expect(ours, name).toBeDefined();
    expect(theirs, name).toBeDefined();
    // ci.yml's steps carry its docs-only `if`; the release has no docs-only path to skip.
    expect({ ...ours, if: undefined }).toEqual({ ...theirs, if: undefined });
  }
  expect(release.indexOf(named(release, "Bound test workers"))).toBeLessThan(position(release, "pnpm test"));
});

it("rehearses a release on dry_run without tagging, publishing or feeding anything (#863)", () => {
  const file = workflow("release-publish.yml");
  const input = file.on.workflow_dispatch.inputs.dry_run;
  expect(input).toMatchObject({ type: "boolean", default: false, required: false });

  const version = named(release, "The version being released");
  expect(version.env).toEqual({ DRY_RUN: "${{ inputs.dry_run }}" });
  // The ref's version is validated as data before it names anything.
  expect(version.run.indexOf("=~ ^[0-9]+")).toBeLessThan(version.run.indexOf('"$DRY_RUN"'));
  // The rehearsal gets its own version, decided before the tag refusal could apply.
  expect(version.run).toMatch(
    /if \[ "\$DRY_RUN" = "true" \]; then\s+# [^\n]*\n\s+version="\$\{version%%-\*\}-dryrun\.\$GITHUB_RUN_NUMBER"/,
  );

  // A real release and a rehearsal are separate jobs; neither runs on the other's dispatch.
  expect(file.jobs.publish.if).toBe("${{ !inputs.dry_run }}");
  const rehearsal = file.jobs.rehearsal;
  expect(rehearsal.if).toBe("${{ inputs.dry_run }}");
  expect(rehearsal.needs).toEqual(["check", "verify", "desktop", "app-verification"]);
  // It checks the assets and creates no release or draft, so there is nothing to clean up.
  expect(rehearsal.permissions).toBeUndefined(); // the workflow's read-only token
  expect(rehearsal.steps.map((s) => s.name ?? s.uses.split("@")[0])).toEqual([
    "actions/checkout",
    "Download the desktop artifacts",
    "Check the rehearsal's release assets",
  ]);
  const assets = named(rehearsal.steps, "Check the rehearsal's release assets");
  expect(assets.env).toEqual({
    SHA: "${{ needs.check.outputs.sha }}",
    VERSION: "${{ needs.check.outputs.version }}",
  });
  expect(assets.run).toContain("-dryrun\\.[0-9]+$");
  expect(assets.run).toContain('python3 tools/deploy/release-assets.py artifacts "$VERSION"');
  expect(assets.run).not.toMatch(/gh |git (tag|push)/);
  expect(assets.run).not.toContain("${{");
});

it("drafts a final with the Ubuntu .deb only, leaving tag and publication to a maintainer", () => {
  const publish = named(workflow("release-publish.yml").jobs.publish.steps, "Tag and release").run;
  // Only a version without a prerelease suffix is a final.
  expect(publish).toContain('case "$version" in *-*) final=false ;; esac');
  const start = publish.indexOf('if [ "$final" = true ]; then');
  const stop = publish.indexOf("exit 0", start);
  expect(start).toBeGreaterThan(-1);
  expect(stop).toBeGreaterThan(start);
  const final = publish.slice(start, stop);
  // Exactly one asset: the Ubuntu amd64 .deb.
  expect(final).toContain('debs=(artifacts/*-"$version"-linux-amd64.deb)');
  expect(final).toContain("if [ ${#debs[@]} -ne 1 ]; then");
  // No second draft: earlier drafts are found by title too, since a draft's tag can read
  // back as `untagged-…`.
  const duplicate = final.indexOf('select(.draft and (.name == \\"v$version\\" or .tag_name == \\"v$version\\"))');
  const create = final.indexOf('gh api -X POST "repos/$GITHUB_REPOSITORY/releases" --input - --jq .id');
  expect(duplicate).toBeGreaterThan(-1);
  expect(create).toBeGreaterThan(duplicate);
  // A draft, never latest, and the id from creation is required and used from then on.
  expect(final).toContain("draft: true");
  expect(final).toContain('make_latest: "false"');
  expect(final).toContain('if ! [[ "$id" =~ ^[0-9]+$ ]]; then');
  expect(final).toContain("releases/$id/assets?name=");
  // Read back by id before reporting success: draft, target and the .deb digest.
  expect(final).toContain('gh api "repos/$GITHUB_REPOSITORY/releases/$id"');
  expect(final).toContain('if [ "$check" != "true true true" ]; then');
  expect(final).not.toContain("--draft=false");
  expect(final).not.toContain("gh release create");
  // The publishing edit comes after the final has stopped; a prerelease still attaches
  // everything and is never latest.
  expect(publish.indexOf('gh release edit "v$version" --draft=false')).toBeGreaterThan(stop);
  expect(publish.slice(stop)).toContain("--prerelease");
});

it("runs nothing after a final's draft that could ship its unsigned build output", () => {
  const steps = workflow("release-publish.yml").jobs.publish.steps;
  const after = steps.slice(steps.findIndex((step) => step.name === "Tag and release") + 1);
  // Any later step (today the legacy feed) must be gated to prereleases.
  for (const step of after) expect(step.if ?? "", step.name).toContain("contains(needs.check.outputs.version, '-')");
});

it("never hands a write token to the ref under test (#863)", () => {
  const file = workflow("release-publish.yml");
  expect(file.permissions).toEqual({ contents: "read" });

  // A rehearsal may name any ref, so its writer trusts only a default-branch workflow.
  const guard = release[0];
  expect(guard.name).toBe("A dry run is dispatched from the default branch");
  expect(guard.if).toBe("${{ inputs.dry_run }}");
  expect(guard.env.DEFAULT).toBe("refs/heads/${{ github.event.repository.default_branch }}");

  // A real release runs the released commit's tooling with write, so that commit must be
  // on the default branch or its version's release line (any commit on them, so a
  // fix-forward release still works). release-lines.test.js runs the check itself.
  const sha = release.findIndex((s) => s.id === "sha");
  const reviewed = release[sha + 1];
  expect(reviewed.name).toBe("A real release builds a reviewed commit from its lane");
  expect(reviewed.if).toBe("${{ !inputs.dry_run }}");
  // The lane policy is main's copy, never the released commit's.
  expect(reviewed.run).toContain('git show "refs/remotes/origin/$DEFAULT_BRANCH:tools/release-lane.js" > "$policy"');
  expect(reviewed.run).toContain('node "$policy" verify "$SHA" "$version"');
  expect(reviewed.run).toContain('if [ "$EVENT" = "workflow_dispatch" ] && [ "$REF" != "refs/heads/$DEFAULT_BRANCH" ]');
  expect(release.findIndex((s) => s.run === "pnpm install --frozen-lockfile")).toBeGreaterThan(sha + 1);

  // Only the publish job gets contents write (sign and server-bundle may only dispatch), and
  // every checkout drops its credentials.
  for (const [name, job] of Object.entries(file.jobs)) {
    if (job.uses) continue;
    const expected =
      name === "publish"
        ? { contents: "write" }
        : ["sign", "server-bundle", "record-line-release"].includes(name)
          ? { actions: "write" }
          : name === "check"
            ? { contents: "read", checks: "read" }
            : name === "verify"
              ? { contents: "read" }
              : null;
    expect(job.permissions ?? null, name).toEqual(expected);
    for (const step of job.steps.filter((s) => s.uses?.startsWith("actions/checkout@")))
      expect(step.with["persist-credentials"], name).toBe(false);
  }
  // The rehearsal's asset check runs this workflow's revision, not the rehearsed ref.
  expect(file.jobs.rehearsal.steps[0].with.ref).toBe("${{ github.sha }}");

  // The rehearsed ref is built on hosted runners, without the runner health endpoint.
  for (const call of ["desktop", "app-verification"]) {
    expect(file.jobs[call].with.hosted_only, call).toBe("${{ inputs.dry_run == true }}");
    expect(file.jobs[call].secrets, call).toEqual({
      CI_RUNNER_HEALTH_URL: "${{ !inputs.dry_run && secrets.CI_RUNNER_HEALTH_URL || '' }}",
    });
  }
  // Required for a release; a rehearsal of a ref that predates it reports not applicable.
  expect(file.jobs["app-verification"].with.upgrade_launch_required).toBe("${{ !inputs.dry_run }}");

  // Release verification runs on Tyler's runners when one is idle, picked with the workflow
  // revision's tooling after `check` authorized the commit, and with ci.yml's worker cap and
  // pnpm cache for the runner it gets. Only a trusted source (a real release dispatched from
  // the default branch, or a merged release pull request) gets the health endpoint.
  const trusted =
    "(github.event_name == 'workflow_dispatch' && github.ref == format('refs/heads/{0}', github.event.repository.default_branch) && !inputs.dry_run) || (github.event_name == 'pull_request' && github.event.pull_request.merged)";
  const runner = file.jobs.runner;
  expect(runner.needs).toBe("check");
  expect(runner["runs-on"]).toBe("ubuntu-24.04");
  expect(runner.steps[0].with).toEqual({ "sparse-checkout": "tools", "persist-credentials": false });
  expect(runner.steps[1]).toEqual({
    id: "pick",
    env: {
      FORCE_HOSTED: `\${{ !(${trusted}) && 'true' || vars.CI_FORCE_HOSTED }}`,
      HEALTH_URL: `\${{ (${trusted}) && secrets.CI_RUNNER_HEALTH_URL || '' }}`,
    },
    run: "node tools/linux-runner.js",
  });
  const verify = file.jobs.verify;
  expect(verify.needs).toEqual(["check", "runner"]);
  expect(verify["runs-on"]).toBe("${{ fromJSON(needs.runner.outputs.runner) }}");
  expect(verify.env.WORKERS_CAP).toBe("${{ contains(needs.runner.outputs.runner, 'tyler') && '20' || '2' }}");
  expect(verify.steps.find((s) => s.uses?.startsWith("actions/setup-node@")).with.cache).toBe(
    "${{ !inputs.dry_run && !contains(needs.runner.outputs.runner, 'tyler') && 'pnpm' || '' }}",
  );
  // The same trusted ref `check` checked out, then held to the commit `check` pinned.
  expect(verify.steps[0].with.ref).toBe(
    file.jobs.check.steps.find((s) => s.uses?.startsWith("actions/checkout@")).with.ref,
  );
  expect(verify.steps[1].env).toEqual({ SHA: "${{ needs.check.outputs.sha }}" });
  expect(verify.steps[1].run).toContain('"$(git rev-parse HEAD)" != "$SHA"');

  // Desktop picks runners and its matrix with the workflow revision's tooling, not the ref's.
  const desktop = workflow("desktop.yml");
  expect(desktop.on.workflow_call.inputs.hosted_only).toMatchObject({ type: "boolean", default: false });
  const targets = desktop.jobs.targets.steps;
  expect(targets[0].with).toEqual({ "sparse-checkout": "tools", "persist-credentials": false });
  expect(targets.find((s) => s.id === "pick").env.FORCE_HOSTED).toMatch(/^(true|\$\{\{ inputs\.hosted_only && .+)$/);

  // Its version reaches desktop as data.
  const stamp = workflow("desktop.yml").jobs.package.steps.find((s) => s.name === "The version to stamp");
  expect(stamp.env).toEqual({ VERSION: "${{ inputs.version }}" });
  expect(stamp.run).not.toContain("${{");
});

it("signs a final's commit right after staging its draft, and only a final", () => {
  const sign = workflow("release-publish.yml").jobs.sign;
  expect(sign.needs).toEqual(["check", "publish"]);
  expect(sign.if).toBe(
    "${{ !inputs.dry_run && !contains(needs.check.outputs.version, '-') && vars.ORRERY_RELEASE_AUTO_SIGN == 'true' }}",
  );
  expect(sign.steps.some((s) => s.uses)).toBe(false);
  expect(sign.steps[0].run).toContain(
    'gh workflow run windows-signed.yml --repo "$GITHUB_REPOSITORY" --ref main -f source_sha="$SHA"',
  );
});

it("attaches only re-verified signed x64 and arm64 installers, through the re-validating script", () => {
  const text = readFileSync(".github/workflows/release-attach-signed.yml", "utf8");
  const wf = workflow("release-attach-signed.yml");
  // Dispatched by the signing run's own last job: GitHub starts no workflow_run for a run the
  // workflow token dispatched, which is how release-publish's sign job starts it.
  expect(Object.keys(wf.on).sort()).toEqual(["schedule", "workflow_dispatch"]);
  expect(text).not.toMatch(/^\s+workflow_run:/m);
  const handOff = workflow("windows-signed.yml").jobs["hand-off"];
  expect(handOff.needs).toEqual(["resolve", "sign"]);
  expect(handOff.if).toBe("github.ref == 'refs/heads/main' && vars.ORRERY_RELEASE_AUTO_SIGN == 'true'");
  expect(handOff.permissions).toEqual({ actions: "write" });
  // A failed dispatch never fails the signing run, so select and reconcile still accept it.
  expect(handOff["continue-on-error"]).toBe(true);
  expect(handOff.steps.every((s) => !s.uses)).toBe(true);
  expect(handOff.steps[0].run).toContain(
    'gh workflow run release-attach-signed.yml --repo "$GITHUB_REPOSITORY" --ref main -f signed_run_id="$GITHUB_RUN_ID"',
  );
  // Attachment and publication share one queue, so they never interleave; reconcile, which
  // only dispatches, queues on its own.
  expect(wf.jobs.attach.concurrency).toEqual({
    group: "release-draft-writes",
    "cancel-in-progress": false,
    queue: "max",
  });
  expect(workflow("release-publish-final.yml").concurrency).toEqual({
    group: "release-draft-writes",
    "cancel-in-progress": false,
    queue: "max",
  });
  expect(wf.jobs.reconcile.concurrency.group).toBe("release-attach-reconcile");
  expect(wf.permissions).toEqual({ contents: "read" });
  // The automatic paths are behind their own default-off switch; a dispatch by run id is not.
  expect(wf.jobs.attach.if).toBe(
    "github.event_name == 'workflow_dispatch' && inputs.signed_run_id != '' && github.ref == 'refs/heads/main'",
  );
  expect(wf.jobs.attach.env.RUN_ID).toBe("${{ inputs.signed_run_id }}");
  // It waits for the signing run (which dispatched it) to finish before select checks it.
  const find = wf.jobs.attach.steps.find((s) => s.id === "find").run;
  expect(find.indexOf('release-attach.sh wait-run "$RUN_ID"')).toBeGreaterThan(0);
  expect(find.indexOf('release-attach.sh wait-run "$RUN_ID"')).toBeLessThan(find.indexOf("release-attach.sh select"));
  // Then it dispatches the arm64 acceptance for the draft it attached to.
  const accept = wf.jobs["accept-arm64"];
  expect(accept.needs).toBe("attach");
  expect(accept.if).toBe("needs.attach.outputs.id != ''");
  expect(accept.permissions).toEqual({ actions: "write" });
  expect(accept.steps.every((s) => !s.uses)).toBe(true);
  expect(accept.steps[0].run).toContain(
    'gh workflow run release-accept-arm64.yml --repo "$GITHUB_REPOSITORY" --ref main -f release_id="$ID"',
  );
  expect(wf.jobs.reconcile.if).toContain("github.event_name == 'schedule' && vars.ORRERY_RELEASE_AUTO_SIGN == 'true'");
  const steps = wf.jobs.attach.steps.map((s) => s.name ?? s.uses);
  const verify = steps.indexOf("Verify both installers' signatures, timestamps and publisher");
  const attachStep = steps.findIndex((n) => n?.startsWith("Attach it to the draft by id"));
  expect(verify).toBeGreaterThan(0);
  expect(attachStep).toBeGreaterThan(verify);
  expect(wf.jobs.attach.steps[verify].run).toContain("foreach ($arch in 'x64', 'arm64')");
  expect(wf.jobs.attach.steps[attachStep].run).toContain(
    'bash tools/deploy/release-attach.sh attach "$ID" "$SHA" "$VERSION" "$RUN_ID" "$file" "$arm_file"',
  );
  expect(wf.jobs.reconcile.steps.map((s) => s.run).filter(Boolean)).toEqual([
    "bash tools/deploy/release-attach.sh reconcile",
    "bash tools/deploy/release-attach.sh upgrade-reconcile",
    'gh workflow run release-accept-arm64.yml --repo "$GITHUB_REPOSITORY" --ref main',
  ]);
  expect(text).not.toMatch(/draft=false|make_latest|feed-r2/);
  const script = readFileSync("tools/deploy/release-attach.sh", "utf8");
  // The signing run itself is checked before any draft is selected, on every path.
  expect(script).toContain(
    'if [[ "$facts" != ".github/workflows/windows-signed.yml $REPO $REPO workflow_dispatch main completed success" ]]; then',
  );
  expect(script).toContain('marker="<!-- orrery-signed-run: $run $want -->"');
  expect(script).toContain('arm_marker="<!-- orrery-signed-run-arm64: $run $arm_want -->"');
  // Only `publish` (Release (publish final)) publishes; attach and reconcile never do, and the
  // read-only `publish-plan` just before it only says what publish would do.
  const attachPart = script.slice(script.indexOf("\n  attach)"), script.indexOf("\n  publish-plan)"));
  expect(attachPart).not.toMatch(/draft=false|make_latest|"draft": *false/);
});

it("publishes a final only from main, through the checking script, and hands over to the feed", () => {
  const wf = workflow("release-publish-final.yml");
  expect(wf.on).toEqual({
    workflow_dispatch: {
      inputs: {
        release_id: { description: "The accepted draft's release id", required: true },
        version: { description: "Version (X.Y.Z)", required: true },
        source_sha: { description: "The commit native acceptance was run for (40 hex)", required: true },
        deb_sha256: { description: "SHA-256 of the Ubuntu .deb that passed native acceptance", required: true },
        exe_sha256: {
          description: "SHA-256 of the Windows x64 installer that passed native acceptance",
          required: true,
        },
      },
    },
  });
  expect(wf.permissions).toEqual({ contents: "read" });
  const job = wf.jobs.publish;
  expect(job.if).toBe("github.ref == 'refs/heads/main'");
  expect(job.permissions).toEqual({ contents: "write", actions: "write" });
  expect(job.steps[1].run).toBe('bash tools/deploy/release-attach.sh publish "$ID" "$VERSION" "$SHA" "$DEB" "$EXE"');
  expect(job.steps[1].run).not.toContain("${{");
  // After the publish read-back: the feed handover, then main's record of a line release.
  expect(job.steps[1].id).toBe("publish");
  expect(job.steps[2].run).toBe('gh workflow run feed-auto.yml --repo "$GITHUB_REPOSITORY" --ref main');
  expect(job.steps[3].name).toBe("Record a line release on main");
  expect(job.steps[3].run).toContain("gh workflow run release-sync-main.yml");
});

it("never lets the notes handover suppress the feed, or the feed's suppress the notes", () => {
  const steps = workflow("release-publish-final.yml").jobs.publish.steps;
  const feed = steps.findIndex((s) => s.run?.includes("feed-auto.yml"));
  const notes = steps.findIndex((s) => s.run?.includes("release-sync-main.yml"));
  // A failed step skips every later step that keeps the default success() condition, so the
  // feed goes first and the notes step runs on the publish's outcome alone.
  expect(feed).toBeGreaterThan(1);
  expect(notes).toBe(steps.length - 1);
  expect(feed).toBeLessThan(notes);
  expect(steps[feed]["continue-on-error"]).toBeUndefined();
  expect(steps[notes].if).toBe("${{ !cancelled() && steps.publish.outcome == 'success' }}");
  for (const s of steps.slice(1, feed)) expect(s.run ?? "").not.toContain("release-sync-main");
});

it("dispatches the signed server bundle for every real release, never a rehearsal (#876)", () => {
  const job = workflow("release-publish.yml").jobs["server-bundle"];
  expect(job.needs).toEqual(["check", "publish"]);
  expect(job.if).toBe("${{ !inputs.dry_run }}");
  expect(job.steps.some((step) => step.uses)).toBe(false);
  expect(job.steps[0].run).toContain(
    'gh workflow run release-server-bundle.yml --repo "$GITHUB_REPOSITORY" --ref main \\\n  -f version="$VERSION" -f source_sha="$SHA"',
  );
});

it("signs the server bundle only from main, in a job that runs none of the release commit (#876)", () => {
  const file = workflow("release-server-bundle.yml");
  expect(file.permissions).toEqual({ contents: "read" });
  expect(Object.keys(file.on).sort()).toEqual(["schedule", "workflow_dispatch"]);
  const { resolve, build, sign, verify, attach, reconcile } = file.jobs;
  expect(resolve.if).toBe("github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'");
  expect(reconcile.if).toBe("github.event_name == 'schedule' && github.ref == 'refs/heads/main'");

  // id-token only where nothing from the release commit runs, and nowhere else.
  for (const [name, job] of Object.entries(file.jobs))
    expect(job.permissions?.["id-token"] ?? null, name).toBe(["sign", "sign-arm64"].includes(name) ? "write" : null);
  for (const signer of [sign, file.jobs["sign-arm64"]]) {
    expect(signer.permissions).toEqual({ contents: "read", "id-token": "write" });
    expect(signer.steps.some((step) => step.uses?.startsWith("actions/checkout@"))).toBe(false);
    expect(signer.steps.some((step) => /pnpm|node /.test(step.run ?? ""))).toBe(false);
    const signing = signer.steps.find((step) => step.name === "Sign").run;
    expect(signing).toContain('cosign sign-blob --yes --bundle "$manifest.sigstore.json" "$manifest"');
    // Only GitHub's own actions run while the job holds its OIDC token.
    for (const step of signer.steps) if (step.uses) expect(step.uses).toMatch(/^actions\//);
  }

  // The release commit is built with a read-only token; main's tooling does everything else.
  expect(build.permissions).toEqual({ contents: "read" });
  expect(build.steps[0].with).toEqual({ ref: "${{ inputs.source_sha }}", "persist-credentials": false });
  expect(file.jobs["build-arm64"].permissions).toEqual({ contents: "read" });
  expect(file.jobs["build-arm64"].steps[0].with).toEqual({
    ref: "${{ inputs.source_sha }}",
    "persist-credentials": false,
  });
  for (const job of [resolve, verify, attach, reconcile, file.jobs["verify-arm64"], file.jobs["attach-arm64"]])
    expect(job.steps[0].with).toEqual({ ref: "${{ github.sha }}", "persist-credentials": false });

  // The clean-host check gates the attach, and the attach shares the draft-writes queue: it
  // rewrites the release notes like every other member, so it must never interleave with one.
  expect(verify.needs).toEqual(["resolve", "sign"]);
  expect(attach.needs).toEqual(["resolve", "verify", "verify-arm64"]);
  expect(attach.if).toBe("${{ !cancelled() && needs.verify.result == 'success' }}");
  expect(attach.concurrency).toEqual({ group: "release-draft-writes", "cancel-in-progress": false, queue: "max" });
  expect(file.concurrency).toEqual({
    group: "release-server-bundle-${{ inputs.version || 'reconcile' }}",
    "cancel-in-progress": false,
  });
  const staging = verify.steps.find((step) => step.name === "Stage it with Python 3 alone").run;
  // The clean host is a fixed image: its multi-architecture index, by digest.
  expect(staging).toMatch(/^ *image=python:3\.12-slim-bookworm@sha256:[0-9a-f]{64}$/m);
  expect(staging).toContain("stage --bundle");
  expect(staging).toContain("for tool in gh git mise pnpm node; do");
  // The staging user is a synthetic, named, non-root account added to the image's own account
  // files, never the runner's, and the container checks that its uid resolves to it.
  expect(staging).toContain('docker run --rm "$image" cat /etc/passwd > "$accounts/passwd"');
  expect(staging).toContain(
    'echo "orrery-stage:x:$uid:$gid:Orrery staging:$srv:/usr/sbin/nologin" >> "$accounts/passwd"',
  );
  expect(staging).toContain('-v "$accounts/passwd:/etc/passwd:ro" -v "$accounts/group:/etc/group:ro"');
  expect(staging).not.toContain("-v /etc/passwd");
  expect(staging).toContain('if [ "$name" != orrery-stage ] || [ "$(id -u)" = 0 ]; then');
});

it("pins the same signer identity in the workflow and the adapter (#876)", () => {
  const adapter = readFileSync(new URL("../../tools/deploy/orrery-release.py", import.meta.url), "utf8");
  expect(adapter).toContain('BUNDLE_REPOSITORY = "cschadewitz/Orrery"');
  expect(adapter).toContain(
    'BUNDLE_SIGNER = f"https://github.com/{BUNDLE_REPOSITORY}/.github/workflows/release-server-bundle.yml@refs/heads/main"',
  );
  expect(adapter).toContain('BUNDLE_TRIGGER = "workflow_dispatch"');
  // The signer installs the cosign the adapter verifies with, checked against the same digest.
  const sign = workflow("release-server-bundle.yml").jobs.sign.steps;
  const install = sign.find((step) => step.name === "Install the pinned cosign");
  expect(adapter).toContain(`COSIGN_VERSION = "${install.env.COSIGN_VERSION}"`);
  expect(adapter).toContain(`"x86_64": ("cosign-linux-amd64", "${install.env.COSIGN_SHA256}")`);
  expect(install.run).toContain("sha256sum -c -");
  expect(install.run).toContain("/cosign-linux-amd64");
  // Only GitHub's own actions run while the job holds its OIDC token.
  for (const step of sign) if (step.uses) expect(step.uses).toMatch(/^actions\//);
});

it("accepts the signed arm64 installer on a GitHub-hosted arm64 machine, unattended (#889)", () => {
  const text = readFileSync(".github/workflows/release-accept-arm64.yml", "utf8");
  const wf = workflow("release-accept-arm64.yml");
  // Dispatched by the attach and its reconcile, never by a workflow_run (which GitHub does not
  // start for a run the workflow token dispatched).
  expect(Object.keys(wf.on)).toEqual(["workflow_dispatch"]);
  expect(wf.permissions).toEqual({ contents: "read" });
  expect(wf.jobs.select.if).toBe(
    "github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main' && !inputs.x64_only",
  );
  // Only the jobs that read drafts and write the record may write; the installer runs read-only.
  expect(wf.jobs.select.permissions).toEqual({ contents: "write" });
  expect(wf.jobs.accept.permissions).toBeUndefined();
  expect(wf.jobs.accept["runs-on"]).toBe("windows-11-arm");
  expect(wf.jobs.record.permissions).toEqual({ contents: "write" });
  expect(wf.jobs.record.concurrency).toEqual({
    group: "release-draft-writes",
    "cancel-in-progress": false,
    queue: "max",
  });
  expect(wf.jobs.record.needs).toEqual(["select", "accept"]);
  expect(wf.jobs.record.steps.at(-1).run).toBe(
    'bash tools/deploy/release-attach.sh accept "$ID" "$SHA" "$VERSION" "$GITHUB_RUN_ID" "$DIGEST"',
  );
  const accept = wf.jobs.accept.steps.map((s) => s.run ?? "").join("\n");
  for (const needle of ["Get-AuthenticodeSignature", "0xAA64", "'/S'", "tools/deploy/windows-launch-check.js"])
    expect(accept).toContain(needle);
  // One uninstall entry after each install: the pre-rename name only for the predecessor.
  expect(accept).toContain("node tools/deploy/windows-uninstall-entry.js $role");
  expect(accept).toContain("$env:PREVIOUS predecessor");
  expect(accept).toContain("$env:VERSION candidate");
  // The downloaded bytes are the recorded ones, checked before anything runs them.
  expect(text).toContain('== "$DIGEST" ]] || { echo "::error::downloaded bytes are not $DIGEST"; exit 1; }');
  expect(text).not.toMatch(/secrets\.|draft=false|make_latest|feed-r2/);
  // The baseline is read from the full release list, failing closed; the evidence is kept
  // before the record that points at it.
  expect(text).toContain("gh api --paginate \"repos/$REPO/releases\" --jq '.[]' | jq -s . > releases.json");
  expect(text).toContain('node tools/deploy/feed-arches.js baseline-run "$VERSION" releases.json');
  expect(text).toContain(
    'node tools/deploy/feed-arches.js baseline "$VERSION" "$REPO" releases.json baseline-run.json',
  );
  expect(text).not.toContain("releases/latest");
  const record = wf.jobs.record.steps.map((s) => s.name ?? s.uses);
  expect(record.indexOf("Keep the evidence with this run")).toBeLessThan(
    record.indexOf("Record it, re-validating the draft first"),
  );
  const keep = wf.jobs.record.steps.find((s) => s.name === "Keep the evidence with this run");
  expect(keep.with).toMatchObject({ name: "arm64-acceptance-evidence", "retention-days": 90, overwrite: true });
  // The x64-only decision: dispatch only, from main, in the draft-writes queue.
  expect(wf.jobs["x64-only"].if).toBe(
    "github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main' && inputs.x64_only",
  );
  expect(wf.jobs["x64-only"].concurrency).toEqual({
    group: "release-draft-writes",
    "cancel-in-progress": false,
    queue: "max",
  });
  expect(wf.jobs["x64-only"].steps.at(-1).run).toContain('bash tools/deploy/release-attach.sh x64-only "$ID" "$sha"');
  expect(wf.jobs.select.if).toContain("!inputs.x64_only");
});

it("binds each server bundle run to its version and commit (#876)", () => {
  const file = workflow("release-server-bundle.yml");
  expect(file["run-name"]).toBe("Release (server bundle) v${{ inputs.version }} at ${{ inputs.source_sha }}");
  const script = readFileSync("tools/deploy/release-attach.sh", "utf8");
  expect(script).toContain("|$(server_title) v$version at $sha");
  expect(script).toContain('echo "Release (server bundle)"');
  // The receipt names the jobs exactly as the workflow does.
  for (const job of ["sign", "verify"]) expect(script).toContain(`"${file.jobs[job].name}"`);
  expect(file.jobs.attach.name).toBe(
    "server bundle receipt: release ${{ needs.resolve.outputs.id }} v${{ inputs.version }} ${{ inputs.source_sha }} ${{ needs.verify.outputs.receipt }}",
  );
  expect(script).toContain('local prefix="server bundle receipt"');
  // The receipt is computed only after the clean-host stage, and the attach uploads only those bytes.
  const steps = file.jobs.verify.steps.map((step) => step.name ?? step.uses);
  expect(steps.indexOf("The receipt for exactly these bytes")).toBeGreaterThan(
    steps.indexOf("Stage it with Python 3 alone"),
  );
  expect(file.jobs.attach.needs).toEqual(["resolve", "verify", "verify-arm64"]);
  expect(file.jobs.attach.steps.at(-1).env.VERIFIED).toBe("${{ needs.verify.outputs.digests }}");
});

it("binds each Windows server bundle run to its version and commit, separately from Linux (#1238)", () => {
  const file = workflow("release-server-bundle-windows.yml");
  expect(file["run-name"]).toBe("Release (Windows server bundle) v${{ inputs.version }} at ${{ inputs.source_sha }}");
  expect(file.env.SERVER_PLATFORM).toBe("win-x64");
  const script = readFileSync("tools/deploy/release-attach.sh", "utf8");
  expect(script).toContain('echo "Release (Windows server bundle)"');
  expect(script).toContain("echo release-server-bundle-windows.yml");
  for (const job of ["sign", "verify"]) expect(script).toContain(`"${file.jobs[job].name}"`);
  expect(file.jobs.verify["runs-on"]).toMatch(/^windows-/);
  // The build runs the release commit's code in the default branch's context: no shared cache.
  const node = file.jobs.build.steps.find((step) => step.uses?.startsWith("actions/setup-node@"));
  expect(node.with["package-manager-cache"]).toBe(false);
  expect(node.with.cache).toBeUndefined();
  expect(file.jobs.attach.name).toBe(
    "windows server bundle receipt: release ${{ needs.resolve.outputs.id }} v${{ inputs.version }} ${{ inputs.source_sha }} ${{ needs.verify.outputs.receipt }}",
  );
  expect(script).toContain('prefix="windows server bundle receipt"');
  // Signed by this workflow's own identity, and verified on Windows against exactly it.
  const identity = ".github/workflows/release-server-bundle-windows.yml@refs/heads/main";
  expect(file.jobs.sign.steps.find((step) => step.name === "Sign").run).toContain(identity);
  const check = file.jobs.verify.steps.find(
    (step) => step.name === "Verify the signature with the pinned cosign for Windows",
  );
  expect(check.run).toContain(identity);
  expect(check.env.COSIGN_VERSION).toBe(
    file.jobs.sign.steps.find((step) => step.name === "Install the pinned cosign").env.COSIGN_VERSION,
  );
  // The receipt is computed only after the clean-host run, and the attach uploads only those bytes.
  const steps = file.jobs.verify.steps.map((step) => step.name ?? step.uses);
  expect(steps.indexOf("The receipt for exactly these bytes")).toBeGreaterThan(
    steps.indexOf("Unpack it with Windows' own tools and run it with its node.exe"),
  );
  expect(file.jobs.attach.needs).toEqual(["resolve", "verify"]);
  expect(file.jobs.attach.concurrency.group).toBe("release-draft-writes");
  expect(file.jobs.attach.steps.at(-1).env.VERIFIED).toBe("${{ needs.verify.outputs.digests }}");
});

it("starts the Windows server bundle with the 0.9 line in the dispatch and in release-attach.sh alike (#1238)", () => {
  const dispatch = workflow("release-publish.yml").jobs["server-bundle"].steps[1].run;
  const script = readFileSync("tools/deploy/release-attach.sh", "utf8");
  const from = script.match(/^WIN_SERVER_FROM=(\S+)$/m)[1];
  expect(from).toBe("0.9.0");
  expect(dispatch).toContain(`WIN_SERVER_FROM=${from}`);
  expect(dispatch.indexOf("WIN_SERVER_FROM=")).toBeLessThan(dispatch.indexOf("gh workflow run"));
  expect(dispatch).toContain("gh workflow run release-server-bundle-windows.yml");
});

it("runs the release commit only after resolve trusts it, read-only and with no Actions cache, on every platform", () => {
  // Every job of this workflow runs in main's cache scope, where a saved cache is later restored
  // by trusted runs (CodeQL's actions/cache-poisoning/poisonable-step). The only jobs that run a
  // commit other than main's are the bundle builds, and each runs only once resolve has proved
  // that commit is the release's, on its protected release/X.Y line.
  const file = workflow("release-server-bundle.yml");
  const { jobs } = file;
  const checkouts = (job) => (job.steps ?? []).filter((step) => step.uses?.startsWith("actions/checkout@"));
  const builders = Object.entries(jobs)
    .filter(([, job]) => checkouts(job).some((step) => step.with?.ref !== "${{ github.sha }}"))
    .map(([name]) => name);
  expect(builders).toEqual(["build", "build-arm64"]);
  const output = { build: "build-x64", "build-arm64": "build-arm64" };
  for (const name of builders) {
    const job = jobs[name];
    expect(
      checkouts(job).map((step) => step.with),
      name,
    ).toEqual([{ ref: "${{ inputs.source_sha }}", "persist-credentials": false }]);
    // Only after resolve succeeded and asked for this bundle: no status function that would let
    // it run after a failed or skipped resolve (a schedule run skips resolve, so builds nothing).
    expect(job.needs, name).toBe("resolve");
    expect(job.if, name).toBe(`needs.resolve.outputs.${output[name]} == 'true'`);
    expect(job.permissions, name).toEqual({ contents: "read" });
  }
  expect(jobs.resolve.if).toBe("github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'");
  expect(jobs.resolve.steps.map((step) => step.run ?? step.uses.split("@")[0])).toEqual([
    "actions/checkout",
    'bash tools/deploy/release-attach.sh server-target "$VERSION" "$SHA" >> "$GITHUB_OUTPUT"',
  ]);
  // server-target says build=true only after the lane, the one release and its target checked out.
  const script = readFileSync("tools/deploy/release-attach.sh", "utf8");
  const target = script.slice(script.indexOf("\n  server-target)"), script.indexOf("\n  server-attach)"));
  const at = (text) => {
    expect(target).toContain(text);
    return target.indexOf(text);
  };
  expect(at('release-lane.js" on-lane "$sha" "$version"')).toBeLessThan(at("release_for_server "));
  expect(at("release_for_server ")).toBeLessThan(at("printf 'build-%s=%s\\n'"));
  // No job restores or saves an Actions cache: no cache action, no setup-node cache (an absent
  // `cache` still lets setup-node detect a package manager and cache it), no pnpm store cache.
  for (const [name, job] of Object.entries(jobs))
    for (const step of job.steps ?? []) {
      expect(step.uses ?? "", `${name} ${step.name}`).not.toMatch(/^actions\/cache(\/(restore|save))?@/);
      if (step.uses?.startsWith("actions/setup-node@"))
        expect(step.with, name).toEqual({ "node-version": 24, "package-manager-cache": false });
      if (step.uses?.startsWith("pnpm/action-setup@")) expect(step.with, name).toBeUndefined();
    }
});

it("runs the release commit for the Windows bundle only after resolve trusts it, read-only and with no Actions cache", () => {
  // The same boundary as above, for release-server-bundle-windows.yml: `native` (#2413) and `build`.
  const { jobs } = workflow("release-server-bundle-windows.yml");
  const checkouts = (job) => (job.steps ?? []).filter((step) => step.uses?.startsWith("actions/checkout@"));
  const builders = Object.entries(jobs)
    .filter(([, job]) => checkouts(job).some((step) => step.with?.ref !== "${{ github.sha }}"))
    .map(([name]) => name);
  expect(builders).toEqual(["native", "build"]);
  for (const name of builders) {
    expect(
      checkouts(jobs[name]).map((step) => step.with),
      name,
    ).toEqual([{ ref: "${{ inputs.source_sha }}", "persist-credentials": false }]);
    expect([jobs[name].needs].flat(), name).toContain("resolve");
    // No condition of its own, so a failed or skipped resolve (every schedule run) skips it.
    expect(jobs[name].if, name).toBeUndefined();
    expect(jobs[name].permissions, name).toEqual({ contents: "read" });
  }
  expect(jobs.resolve.if).toBe("github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'");
  expect(jobs.resolve.steps.map((step) => step.run ?? step.uses.split("@")[0])).toEqual([
    "actions/checkout",
    'bash tools/deploy/release-attach.sh server-target "$VERSION" "$SHA" >> "$GITHUB_OUTPUT"',
  ]);
  for (const name of builders)
    for (const step of jobs[name].steps) {
      expect(step.uses ?? "", `${name} ${step.name}`).not.toMatch(/^actions\/cache(\/(restore|save))?@/);
      if (step.uses?.startsWith("actions/setup-node@"))
        expect(step.with, name).toEqual({ "node-version": 24, "package-manager-cache": false });
      if (step.uses?.startsWith("pnpm/action-setup@")) expect(step.with, name).toBeUndefined();
    }
});

it("builds, signs, checks and attaches linux-arm64 in the same run and identity, never holding up linux-x64 (#1858)", () => {
  const file = workflow("release-server-bundle.yml");
  const jobs = file.jobs;
  const script = readFileSync("tools/deploy/release-attach.sh", "utf8");
  // Native arm64 machines build and check it; the signing job is an ordinary one of this file.
  expect(jobs["build-arm64"]["runs-on"]).toBe("ubuntu-24.04-arm");
  expect(jobs["verify-arm64"]["runs-on"]).toBe("ubuntu-24.04-arm");
  const assemble = jobs["build-arm64"].steps.find((s) => s.name === "Assemble the bundle and its manifest").run;
  expect(assemble).toContain("--platform linux-arm64");
  expect(assemble).toContain('[ "$(uname -m)" = aarch64 ] && [ "$(node -p process.arch)" = arm64 ]');
  const node = jobs["build-arm64"].steps.find((step) => step.uses?.startsWith("actions/setup-node@"));
  expect(node.with).toEqual({ "node-version": 24, "package-manager-cache": false });
  // The same identity as linux-x64: BUNDLE_SIGNER is unchanged.
  const identity =
    '--certificate-identity "https://github.com/$GITHUB_REPOSITORY/.github/workflows/release-server-bundle.yml@refs/heads/main"';
  for (const job of ["sign", "sign-arm64"])
    expect(jobs[job].steps.find((s) => s.name === "Sign").run).toContain(identity);
  const install = (job) => jobs[job].steps.find((s) => s.name === "Install the pinned cosign");
  expect(install("sign-arm64").env).toEqual(install("sign").env);
  expect(install("sign-arm64").run).toBe(install("sign").run);
  // The clean arm64 host stages exactly as the linux-x64 one; the receipt is bound to the platform.
  const stage = (job) => jobs[job].steps.find((s) => s.name === "Stage it with Python 3 alone");
  expect(stage("verify-arm64")).toEqual(stage("verify"));
  expect(jobs["verify-arm64"].env).toEqual({ SERVER_PLATFORM: "linux-arm64" });
  expect(jobs["attach-arm64"].env).toEqual({ SERVER_PLATFORM: "linux-arm64" });
  const steps = jobs["verify-arm64"].steps.map((step) => step.name ?? step.uses);
  expect(steps.indexOf("The receipt for exactly these bytes")).toBeGreaterThan(
    steps.indexOf("Stage it with Python 3 alone"),
  );
  // The names release-attach.sh requires of the run.
  for (const job of ["sign-arm64", "verify-arm64"]) expect(script).toContain(`echo "${jobs[job].name}"`);
  expect(jobs["attach-arm64"].name).toBe(
    "linux-arm64 server bundle receipt: release ${{ needs.resolve.outputs.id }} v${{ inputs.version }} ${{ inputs.source_sha }} ${{ needs.verify-arm64.outputs.receipt }}",
  );
  expect(script).toContain('prefix="linux-arm64 server bundle receipt"');
  // Optional while it incubates: no arm64 job can fail the run linux-x64's receipt names, and
  // each is bounded in time. linux-x64 builds, signs and checks without waiting on arm64; its
  // attach waits for the arm64 legs up to the clean host, whatever they concluded, so only the
  // short attach-arm64 and the outcome note run after linux-x64's record.
  for (const job of ["build-arm64", "sign-arm64", "verify-arm64", "attach-arm64"]) {
    expect(jobs[job]["continue-on-error"], job).toBe(true);
    expect(jobs[job]["timeout-minutes"], job).toBeGreaterThan(0);
    expect(jobs[job]["timeout-minutes"], job).toBeLessThanOrEqual(45);
  }
  for (const job of ["resolve", "build", "sign", "verify", "attach"]) {
    expect(jobs[job]["continue-on-error"], job).toBeUndefined();
    expect(
      [jobs[job].needs ?? []].flat().filter((n) => n.endsWith("-arm64")),
      job,
    ).toEqual(job === "attach" ? ["verify-arm64"] : []);
  }
  expect(jobs.attach.if).toBe("${{ !cancelled() && needs.verify.result == 'success' }}");
  const after = Object.entries(jobs)
    .filter(([, job]) => [job.needs ?? []].flat().includes("attach"))
    .map(([name]) => name);
  expect(after).toEqual(["attach-arm64"]);
  // A requested arm64 bundle that was not recorded is said every time, never silently green.
  const outcome = jobs["arm64-outcome"];
  expect(outcome.needs).toEqual(["resolve", "build-arm64", "sign-arm64", "verify-arm64", "attach-arm64"]);
  expect(outcome.if).toBe("${{ !cancelled() && needs.resolve.outputs.build-arm64 == 'true' }}");
  expect(outcome.permissions).toEqual({});
  expect(outcome.steps[0].env.RECORDED).toBe("${{ needs.attach-arm64.outputs.recorded }}");
  expect(outcome.steps[0].run).toContain("::warning title=linux-arm64 server bundle not recorded::");
  expect(jobs["attach-arm64"].outputs).toEqual({ recorded: "${{ steps.attach.outputs.recorded }}" });
  expect(jobs["attach-arm64"].steps.at(-1).run).toMatch(
    /server-attach .*\n *echo recorded=true >> "\$GITHUB_OUTPUT"\n$/,
  );
  // Each leg is built only when the release has no record of it yet, as server-target says.
  expect(jobs.resolve.outputs["build-x64"]).toBe("${{ steps.target.outputs.build-linux-x64 }}");
  expect(jobs.resolve.outputs["build-arm64"]).toBe("${{ steps.target.outputs.build-linux-arm64 }}");
  expect(jobs.build.if).toBe("needs.resolve.outputs.build-x64 == 'true'");
  expect(jobs["build-arm64"].if).toBe("needs.resolve.outputs.build-arm64 == 'true'");
  // It writes only verified bytes, after linux-x64's attach passed or was not needed.
  expect(jobs["sign-arm64"].needs).toEqual(["resolve", "build-arm64"]);
  expect(jobs["verify-arm64"].needs).toEqual(["resolve", "sign-arm64"]);
  expect(jobs["attach-arm64"].needs).toEqual(["resolve", "verify-arm64", "attach"]);
  expect(jobs["attach-arm64"].if).toContain("needs.verify-arm64.outputs.receipt != ''");
  expect(jobs["attach-arm64"].if).toContain("needs.attach.result == 'success'");
  expect(jobs["attach-arm64"].if).toContain(
    "(needs.attach.result == 'skipped' && needs.resolve.outputs.build-x64 == 'false')",
  );
  expect(jobs["attach-arm64"].concurrency).toEqual({
    group: "release-draft-writes",
    "cancel-in-progress": false,
    queue: "max",
  });
  expect(jobs["attach-arm64"].steps.at(-1).env.VERIFIED).toBe("${{ needs.verify-arm64.outputs.digests }}");
  expect(script).toMatch(/^ARM64_SERVER_FROM=0\.10\.0$/m);
});

it("proves the linux-arm64 bundle natively on every change to how it is built (#1858)", () => {
  const check = workflow("linux-arm64-server-bundle.yml");
  expect(check.permissions).toEqual({ contents: "read" });
  expect(check.jobs.bundle["runs-on"]).toBe("ubuntu-24.04-arm");
  for (const path of ["tools/deploy/server-bundle.py", "packages/app/scripts/build-daemon.js", "pnpm-lock.yaml"])
    expect(check.on.pull_request.paths).toContain(path);
  const run = check.jobs.bundle.steps.map((s) => s.run ?? "").join("\n");
  expect(run).toContain("--platform linux-arm64");
  expect(run).toContain("cmp ");
  expect(run).toContain("node tools/deploy/server-bundle-smoke.mjs");
});

it("starts the server bundle with the 0.8 line in the dispatch and in release-attach.sh alike (#876)", () => {
  const dispatch = workflow("release-publish.yml").jobs["server-bundle"].steps[0].run;
  const script = readFileSync("tools/deploy/release-attach.sh", "utf8");
  const from = script.match(/^SERVER_FROM=(\S+)$/m)[1];
  expect(from).toBe("0.8.0");
  expect(dispatch).toContain(`SERVER_FROM=${from}`);
  expect(dispatch.indexOf("SERVER_FROM=")).toBeLessThan(dispatch.indexOf("gh workflow run"));
  expect(dispatch).toContain('"${VERSION%%-*}" | sort -V | head -n1)" != "$SERVER_FROM"');
});

it("takes the release's identity only from the hosted check, never from the self-hosted verification", () => {
  const file = workflow("release-publish.yml");
  const hosted = (job) => job["runs-on"] === "ubuntu-24.04";
  // `check` decides what is released and whether it may be: hosted, and it runs none of the
  // ref's code (no install, no build, no test).
  const check = file.jobs.check;
  expect(hosted(check)).toBe(true);
  expect(Object.keys(check.outputs).sort()).toEqual(["sha", "version"]);
  for (const step of check.steps) {
    expect(step.uses?.startsWith("pnpm/") ?? false, step.name).toBe(false);
    expect(step.run ?? "", step.name).not.toMatch(/\bpnpm\b|npm (ci|install|run)/);
  }
  // `verify` only passes or fails: no outputs, and nothing reads any.
  expect(file.jobs.verify.outputs).toBeUndefined();
  const text = readFileSync(new URL("../../.github/workflows/release-publish.yml", import.meta.url), "utf8");
  expect(text).not.toMatch(/needs\.verify\./);
  // The picked runner is read by `verify` alone.
  for (const [name, job] of Object.entries(file.jobs))
    if (name !== "verify") expect(JSON.stringify(job), name).not.toContain("needs.runner.outputs");
  // Every job that writes or dispatches is hosted, waits for `verify` (directly, or through
  // `publish`), and takes the commit and version from `check` alone.
  const writers = ["publish", "sign", "server-bundle", "record-line-release"];
  for (const name of [...writers, "rehearsal"]) {
    const job = file.jobs[name];
    expect(hosted(job), name).toBe(true);
    const needs = [job.needs].flat();
    expect(needs.includes("verify") || needs.includes("publish"), name).toBe(true);
    const refs = JSON.stringify(job).match(/needs\.[a-z-]+\.outputs\.[a-z_]+/g) ?? [];
    for (const ref of refs) expect(ref, name).toMatch(/^needs\.check\.outputs\.(sha|version)$/);
  }
  expect(file.jobs.publish.needs).toEqual(["check", "verify", "desktop", "app-verification"]);
  // The builds take the same hosted identity.
  for (const call of ["desktop", "app-verification"]) {
    // Inputs come from `check`; they start only once `verify` has passed.
    expect(file.jobs[call].needs, call).toEqual(["check", "verify"]);
    expect(file.jobs[call].with.ref, call).toBe("${{ needs.check.outputs.sha }}");
  }
  expect(file.jobs.desktop.with.version).toBe("${{ needs.check.outputs.version }}");
});

it("restores and saves no Actions cache while rehearsing an arbitrary ref, in any job it reaches", () => {
  // A rehearsal runs its ref's install scripts in the default branch's cache scope, where a
  // saved cache would later be restored by trusted runs. Real releases keep their caches.
  const file = workflow("release-publish.yml");
  expect(file.jobs.verify.steps.find((s) => s.uses?.startsWith("actions/setup-node@")).with.cache).toMatch(
    /^\$\{\{ !inputs\.dry_run && /,
  );
  const callees = { desktop: "desktop.yml", "app-verification": "app-smoke.yml" };
  for (const [call, name] of Object.entries(callees)) {
    expect(file.jobs[call].with.caches, call).toBe("${{ inputs.dry_run != true }}");
    const callee = workflow(name);
    expect(callee.on.workflow_call.inputs.caches, name).toMatchObject({ type: "boolean", default: true });
    let setups = 0;
    for (const [job, { steps = [] }] of Object.entries(callee.jobs))
      for (const step of steps) {
        if (step.uses?.startsWith("actions/setup-node@") && step.with?.cache !== undefined) {
          setups++;
          expect(step.with.cache, `${name} ${job}`).toBe("${{ inputs.caches != false && 'pnpm' || '' }}");
        }
        if (/^actions\/cache(\/(restore|save))?@/.test(step.uses ?? ""))
          expect(step.if, `${name} ${job} ${step.name}`).toBe("${{ inputs.caches != false }}");
      }
    expect(setups, name).toBeGreaterThan(0);
  }
  // An empty `cache` lets setup-node detect npm from the checked-out package.json and cache it,
  // so every setup-node in verify and both callees turns that off explicitly.
  const setupsIn = (jobs) =>
    Object.values(jobs).flatMap(({ steps = [] }) => steps.filter((s) => s.uses?.startsWith("actions/setup-node@")));
  const all = [
    ...setupsIn({ verify: file.jobs.verify }),
    ...setupsIn(workflow("desktop.yml").jobs),
    ...setupsIn(workflow("app-smoke.yml").jobs),
  ];
  expect(all.length).toBeGreaterThanOrEqual(6);
  for (const step of all) expect(step.with["package-manager-cache"]).toBe(false);
});
