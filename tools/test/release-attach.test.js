/** release-attach.sh against a stateful fake `gh`: attach only to the exact draft it selected. */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

const ATTACH = resolve("tools/deploy/release-attach.sh");
const FEED_AUTO = resolve("tools/deploy/feed-auto.sh");

// A tiny GitHub: releases, run artifacts and signed runs live in FAKE_STATE and change as the
// script writes. `workflow run` and every write are logged to FAKE_LOG. FAKE_PUBLISH_AT_READ=k
// publishes the release on the k-th read of `releases/ID` (before answering it), which is how
// a person publishing the draft mid-run looks to the script.
const FAKE_GH = String.raw`#!/usr/bin/env node
const fs = require("node:fs");
const crypto = require("node:crypto");
const { execFileSync } = require("node:child_process");
const args = process.argv.slice(2);
const log = (entry) => fs.appendFileSync(process.env.FAKE_LOG, JSON.stringify(entry) + "\n");
if (args[0] === "workflow") { log(args); process.exit(0); }
const state = JSON.parse(fs.readFileSync(process.env.FAKE_STATE, "utf8"));
if (args[0] === "run" && args[1] === "download") {
  const evidence = (state.evidence || {})[args[2]];
  if (!evidence) { process.stderr.write("no artifact\n"); process.exit(1); }
  const dir = args[args.indexOf("--dir") + 1];
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(dir + "/evidence.json", JSON.stringify(evidence));
  process.exit(0);
}
const save = () => fs.writeFileSync(process.env.FAKE_STATE, JSON.stringify(state));
const x = args.indexOf("-X");
const method = x < 0 ? "GET" : args[x + 1];
const url = args.find((a) => a.startsWith("repos/") || a.startsWith("https://"));
const path = url.replace(/^https:\/\/uploads\.github\.com\//, "").replace(/^repos\/o\/r\//, "");
const input = () => { const i = args.indexOf("--input"); return args[i + 1] === "-" ? fs.readFileSync(0) : fs.readFileSync(args[i + 1]); };
if (process.env.FAKE_ERROR_PATH && new RegExp(process.env.FAKE_ERROR_PATH).test(path)) {
  process.stderr.write("gh: Service Unavailable (HTTP 503)\n");
  process.exit(1);
}
const byId = (id) => state.releases.find((r) => String(r.id) === id);
let out;
let m;
if (method === "GET" && args.includes("Accept: application/octet-stream") && (m = path.match(/^releases\/assets\/(\d+)$/))) {
  const asset = state.releases.flatMap((r) => r.assets).find((a) => String(a.id) === m[1]);
  if (!asset || asset.content === undefined) { process.stderr.write("HTTP 404\n"); process.exit(1); }
  process.stdout.write(asset.content);
  process.exit(0);
}
if ((m = path.match(/^compare\/([0-9a-f]+)\.\.\.release\/\d+\.\d+$/))) {
  out = { status: (state.onLine || []).includes(m[1]) ? "ahead" : "diverged" };
} else if ((m = path.match(/^rules\/branches\/release\/\d+\.\d+$/))) {
  const check = (context) => ({ context, integration_id: 15368 });
  out = state.unprotectedLine ? [] : [
    { type: "pull_request" }, { type: "non_fast_forward" }, { type: "deletion" },
    { type: "required_status_checks", parameters: { strict_required_status_checks_policy: true,
      required_status_checks: [check("check (node 24)"), check("release line check")] } },
  ];
} else
if (method === "DELETE" && (m = path.match(/^releases\/assets\/(\d+)$/))) {
  for (const r of state.releases) r.assets = r.assets.filter((a) => String(a.id) !== m[1]);
  log(["delete", m[1]]);
  out = {};
} else if (method === "POST" && (m = path.match(/^releases\/(\d+)\/assets\?name=(.+)$/))) {
  const r = byId(m[1]);
  const digest = "sha256:" + crypto.createHash("sha256").update(input()).digest("hex");
  state.nextAsset = (state.nextAsset || 1000) + 1;
  r.assets.push({ id: state.nextAsset, name: m[2], digest, content: input().toString() });
  log(["upload", m[1], m[2]]);
  out = {};
} else if ((m = path.match(/^releases\/(\d+)$/))) {
  const r = byId(m[1]);
  if (!r) { process.stderr.write("HTTP 404\n"); process.exit(1); }
  if (method === "PATCH") {
    const fields = {};
    args.forEach((a, i) => {
      if (a === "-f") { const [k, ...v] = args[i + 1].split("="); fields[k] = v.join("="); }
      if (a === "-F") { const [k, ...v] = args[i + 1].split("="); fields[k] = JSON.parse(v.join("=")); }
    });
    Object.assign(r, args.includes("--input") ? JSON.parse(input().toString()) : fields);
    if (fields.draft === false) {
      r.published_at = "2026-11-21T22:00:00Z";
      state.tags[r.tag_name] = r.target_commitish;
      // As GitHub does: only an explicit make_latest moves Latest.
      if (fields.make_latest === "true") state.latest = r.id;
    }
    log(["patch", m[1], ...Object.keys(fields)]);
  } else {
    state.reads = (state.reads || 0) + 1;
    // FAKE_RENAME_AT_READ=k:ID:NAME renames asset ID on the k-th read, as a maintainer editing
    // the draft between two of the script's reads would.
    if (process.env.FAKE_LOG_READS) log(["read", m[1], state.reads]);
    const rename = (process.env.FAKE_RENAME_AT_READ || "").split(":");
    if (rename.length === 3 && String(state.reads) === rename[0])
      for (const a of r.assets) if (String(a.id) === rename[1]) a.name = rename[2];
    // FAKE_PUBLISH_DRAFT_AT_READ=k: a maintainer publishes the draft on the k-th read.
    if (String(state.reads) === process.env.FAKE_PUBLISH_DRAFT_AT_READ) {
      r.draft = false;
      r.published_at = "2026-11-21T22:00:00Z";
    }
    if (String(state.reads) === process.env.FAKE_PUBLISH_AT_READ) {
      r.draft = false;
      r.published_at = "2026-11-21T22:00:00Z";
    }
  }
  out = r;
} else if (path === "releases/latest") {
  out = byId(String(state.latest));
} else if ((m = path.match(/^git\/ref\/tags\/(.+)$/))) {
  if (state.tags[m[1]]) out = { object: { sha: state.tags[m[1]] } };
} else if ((m = path.match(/^actions\/runs\/(\d+)$/))) {
  out = state.runs[m[1]];
  // A run still going for its first reads (wait-run polls it).
  const seq = (state.statusSeq || {})[m[1]];
  if (out && seq && seq.length) out = { ...out, status: seq.shift() };
} else if ((m = path.match(/^actions\/runs\/(\d+)\/jobs/))) {
  if (state.runs[m[1]]) out = { jobs: (state.jobs || {})[m[1]] || [] };
} else if ((m = path.match(/^contents\/tools\/deploy\/server-bundle\.py\?ref=([0-9a-f]{40})$/))) {
  // A release commit's server-bundle.py: it assembles linux-arm64 unless the state says not.
  const platforms = (state.noArm64Commits || []).includes(m[1]) ? '"linux-x64": {}' : '"linux-x64": {},\n    "linux-arm64": {}';
  out = { content: Buffer.from("PLATFORMS = {\n    " + platforms + "\n}\n").toString("base64") };
} else if ((m = path.match(/^commits\/(.+)$/))) {
  if (state.tags[m[1]]) out = { sha: state.tags[m[1]] };
} else if ((m = path.match(/^releases\/tags\/(.+)$/))) {
  out = state.releases.find((r) => r.tag_name === m[1]);
} else if (/^releases(\?|$)/.test(path)) {
  out = state.releases;
} else if ((m = path.match(/^actions\/runs\/(\d+)\/artifacts/))) {
  out = { artifacts: state.artifacts[m[1]] || [] };
} else if (path.startsWith("actions/workflows/release-upgrade-check.yml/runs")) {
  out = { workflow_runs: state.upgradeRuns || [] };
} else if (path.startsWith("actions/workflows/windows-signed.yml/runs")) {
  out = { workflow_runs: state.signedRuns.map((id) => ({ id })) };
}
if (out === undefined) { process.stderr.write("HTTP 404 " + path + "\n"); process.exit(1); }
save();
const json = JSON.stringify(out);
const q = args.indexOf("--jq");
process.stdout.write(q < 0 ? json + "\n" : execFileSync("jq", ["-r", args[q + 1]], { input: json }));
`;

const dirs = [];
afterEach(() => dirs.splice(0).forEach((d) => rmSync(d, { recursive: true, force: true })));

const SHA = "c".repeat(40);
const OTHER = "e".repeat(40);
const DEB = { name: "Orrery-0.8.0-linux-amd64.deb", digest: "sha256:" + "d".repeat(64) };
// A final draft already carries its signed server bundle (#876): the three files, the record
// naming run 55, and run 55 itself (a successful Release (server bundle) run for v0.8.0 at SHA).
const sha256 = (text) => "sha256:" + createHash("sha256").update(text).digest("hex");
const serverNames = (version = "0.8.0") =>
  ["tar.xz", "manifest.json", "manifest.json.sigstore.json"].map((ext) => `orrery-server-${version}-linux-x64.${ext}`);
const serverFiles = (version = "0.8.0", sha = SHA, tag = "bundle") => {
  const [archive, manifest, signature] = serverNames(version);
  const archiveContent = `${tag} archive ${version}`;
  const manifestContent = JSON.stringify({
    schema: "orrery-server-bundle/1",
    version,
    sourceSha: sha,
    platform: "linux-x64",
    archive: { name: archive, sha256: sha256(archiveContent).slice(7) },
  });
  return [
    [archive, archiveContent],
    [manifest, manifestContent],
    [signature, `${tag} sigstore bundle`],
  ].map(([name, content], i) => ({ id: 901 + i, name, digest: sha256(content), content }));
};
const SERVER = serverFiles();
const serverRecord = (run = 55, files = SERVER) =>
  `<!-- orrery-server-run: ${run} ${files.map((a) => a.digest).join(" ")} -->`;
const SERVER_RECORD = serverRecord();
const serverRun = (version = "0.8.0", sha = SHA) => ({
  path: ".github/workflows/release-server-bundle.yml",
  repository: { full_name: "o/r" },
  head_repository: { full_name: "o/r" },
  event: "workflow_dispatch",
  head_branch: "main",
  status: "completed",
  conclusion: "success",
  display_title: `Release (server bundle) v${version} at ${sha}`,
});
const serverReceipt = (id = 7, version = "0.8.0", sha = SHA, files = SERVER) =>
  `server bundle receipt: release ${id} v${version} ${sha} ` +
  sha256(
    `orrery-server-receipt/1 release=${id} version=${version} sha=${sha} files=${files.map((a) => a.digest).join(" ")}`,
  );
const SERVER_JOBS = ["sign the manifest (keyless, GitHub OIDC)", "stage --bundle on a clean host", serverReceipt()].map(
  (name) => ({ name, status: "completed", conclusion: "success" }),
);
const draft = (over = {}) => ({
  id: 7,
  tag_name: "v0.8.0",
  name: "v0.8.0",
  draft: true,
  prerelease: false,
  published_at: null,
  target_commitish: SHA,
  body: `Notes.\n\n${SERVER_RECORD}`,
  assets: [DEB, ...SERVER],
  ...over,
});
const artifact = (sha = SHA, expired = false) => ({ name: `windows-signed-${sha}`, expired });

const goodRun = {
  path: ".github/workflows/windows-signed.yml",
  repository: { full_name: "o/r" },
  head_repository: { full_name: "o/r" },
  event: "workflow_dispatch",
  head_branch: "main",
  status: "completed",
  conclusion: "success",
};

function setup({
  releases = [draft()],
  artifacts = { 100: [artifact()] },
  signedRuns = [100],
  runs = Object.fromEntries(Object.keys(artifacts).map((id) => [id, goodRun])),
} = {}) {
  const root = mkdtempSync(join(tmpdir(), "orrery-release-attach-"));
  dirs.push(root);
  writeFileSync(join(root, "gh"), FAKE_GH);
  chmodSync(join(root, "gh"), 0o755);
  writeFileSync(
    join(root, "state.json"),
    JSON.stringify({
      releases,
      artifacts,
      signedRuns,
      runs: { 55: serverRun(), ...runs },
      jobs: { 55: SERVER_JOBS },
      tags: {},
    }),
  );
  writeFileSync(join(root, "log"), "");
  mkdirSync(join(root, "signed"));
  const exe = join(root, "signed", "Orrery-0.8.0-win-x64.exe");
  writeFileSync(exe, "signed installer bytes");
  const digest = "sha256:" + createHash("sha256").update("signed installer bytes").digest("hex");
  const armExe = join(root, "signed", "Orrery-0.8.0-win-arm64.exe");
  writeFileSync(armExe, "signed arm64 installer bytes");
  const armDigest = "sha256:" + createHash("sha256").update("signed arm64 installer bytes").digest("hex");
  const run = (script, args, env = {}) =>
    spawnSync("bash", [script, ...args], {
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${root}:${process.env.PATH}`,
        FAKE_STATE: join(root, "state.json"),
        FAKE_LOG: join(root, "log"),
        REPO: "o/r",
        GITHUB_STEP_SUMMARY: "",
        ...env,
      },
    });
  // x64 only, as before #889; attachBoth is what release-attach-signed.yml runs now.
  const attach = (env, runId = "100") => run(ATTACH, ["attach", "7", SHA, "0.8.0", runId, exe], env);
  const attachBoth = (env, runId = "100") => run(ATTACH, ["attach", "7", SHA, "0.8.0", runId, exe, armExe], env);
  const accept = (env, digestArg = armDigest) => run(ATTACH, ["accept", "7", SHA, "0.8.0", "900", digestArg], env);
  const state = () => JSON.parse(readFileSync(join(root, "state.json"), "utf8"));
  const edit = (fn) => {
    const st = state();
    fn(st);
    st.reads = 0;
    writeFileSync(join(root, "state.json"), JSON.stringify(st));
  };
  const writes = () =>
    readFileSync(join(root, "log"), "utf8")
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l));
  const marker = (runId = 100) => `<!-- orrery-signed-run: ${runId} ${digest} -->`;
  const armMarker = (runId = 100) => `<!-- orrery-signed-run-arm64: ${runId} ${armDigest} -->`;
  const acceptMarker = (runId = 900, d = armDigest) => `<!-- orrery-arm64-accepted: ${runId} ${d} -->`;
  // What a real acceptance run leaves: its run facts and its evidence artifact.
  const evidence = (over = {}) => ({
    format: 1,
    run_id: "900",
    release_id: "7",
    version: "0.8.0",
    source_sha: SHA,
    digest: armDigest,
    mode: "fresh",
    previous: null,
    ...over,
  });
  const acceptRun = (over = {}) => ({
    ...goodRun,
    id: 900,
    path: ".github/workflows/release-accept-arm64.yml",
    event: "workflow_run",
    ...over,
  });
  const accepted = (env, { run: runOver = {}, evidence: evidenceOver = {} } = {}) => {
    const result = accept(env);
    edit((st) => {
      st.runs["900"] = acceptRun(runOver);
      st.evidence = { 900: evidence(evidenceOver) };
    });
    return result;
  };
  const x64Only = () => run(ATTACH, ["x64-only", "7", SHA, "0.8.0"]);
  return {
    root,
    run,
    attach,
    attachBoth,
    accept,
    accepted,
    x64Only,
    state,
    edit,
    writes,
    digest,
    armDigest,
    marker,
    armMarker,
    acceptMarker,
  };
}

const UPLOAD = ["upload", "7", "Orrery-0.8.0-win-x64.exe"];
const UPLOAD_ARM = ["upload", "7", "Orrery-0.8.0-win-arm64.exe"];
const RECORD = ["patch", "7"];
const dispatchAttach = (runId) => [
  "workflow",
  "run",
  "release-attach-signed.yml",
  "--repo",
  "o/r",
  "--ref",
  "main",
  "-f",
  `signed_run_id=${runId}`,
];

describe.skipIf(process.platform === "win32")("release-attach.sh", () => {
  it("selects the one final draft at the signed commit, printing only output assignments", () => {
    const f = setup();
    const result = f.run(ATTACH, ["select", "100"]);
    expect(result.status, result.stderr).toBe(0);
    expect(result.stdout).toBe(`artifact=windows-signed-${SHA}\nsha=${SHA}\nid=7\nversion=0.8.0\n`);
  });

  it("waits for the signing run that dispatched the attach to finish, and gives up on one that never does", () => {
    const f = setup();
    f.edit((st) => {
      st.statusSeq = { 100: ["queued", "in_progress", "in_progress"] };
    });
    const fast = { WAIT_RUN_SECONDS: "0" };
    const done = f.run(ATTACH, ["wait-run", "100"], fast);
    expect(done.status, done.stderr).toBe(0);
    expect(done.stdout).toBe("");
    expect(done.stderr).toContain("Run 100 has finished.");
    expect(f.state().statusSeq["100"]).toEqual([]);

    f.edit((st) => {
      st.statusSeq = { 100: ["in_progress", "in_progress", "in_progress"] };
    });
    const stuck = f.run(ATTACH, ["wait-run", "100"], { ...fast, WAIT_RUN_TRIES: "2" });
    expect(stuck.status).toBe(1);
    expect(stuck.stderr).toContain("run 100 is still in_progress");
    expect(f.run(ATTACH, ["wait-run", "x"]).status).not.toBe(0);
  });

  it.each([
    ["another workflow", { path: ".github/workflows/ci.yml" }],
    ["another repository", { head_repository: { full_name: "fork/r" } }],
    ["a push", { event: "push" }],
    ["another branch", { head_branch: "topic" }],
    ["a failed run", { conclusion: "failure" }],
    ["a running run", { status: "in_progress", conclusion: null }],
  ])("selects nothing from %s, with nothing on stdout", (_label, over) => {
    const f = setup({ runs: { 100: { ...goodRun, ...over } } });
    const result = f.run(ATTACH, ["select", "100"]);
    expect(result.status, result.stderr).toBe(0);
    expect(result.stdout).toBe("");
    expect(result.stderr).toContain("not a successful Windows signed (spike) run dispatched from main");
  });

  it("selects nothing without a draft, with an expired or a second artifact, and refuses two drafts", () => {
    for (const f of [
      setup({ releases: [] }),
      setup({ artifacts: { 100: [artifact(SHA, true)] } }),
      setup({ artifacts: { 100: [artifact(), artifact(OTHER)] } }),
    ]) {
      const result = f.run(ATTACH, ["select", "100"]);
      expect(result.status, result.stderr).toBe(0);
      expect(result.stdout).toBe("");
    }
    const two = setup({ releases: [draft(), draft({ id: 8 })] }).run(ATTACH, ["select", "100"]);
    expect(two.status).not.toBe(0);
    expect(two.stderr).toContain("2 final drafts");
  });

  it("records the run first, then uploads, and reads both back; a rerun writes nothing", () => {
    const f = setup();
    const first = f.attach();
    expect(first.status, first.stderr).toBe(0);
    const r = f.state().releases[0];
    expect(r.assets.map((a) => a.digest)).toEqual([DEB.digest, ...SERVER.map((a) => a.digest), f.digest]);
    expect(r.body).toBe(`Notes.\n\n${SERVER_RECORD}\n\n${f.marker()}`);
    expect(f.writes()).toEqual([RECORD, UPLOAD]);
    expect(f.attach().status).toBe(0);
    expect(f.writes()).toHaveLength(2);
  });

  it("records the run on a final whose notes pass the command-line limit, through stdin", () => {
    // 0.9.0's notes ran to ~91,000 characters: past Windows' 32,767-character command line, and this
    // one past Linux's 131,072-byte single-argument limit too, so `jq --arg body` fails on both.
    const notes = `Notes.\n${"- a long line of release notes\n".repeat(4_500)}\n${SERVER_RECORD}`;
    const f = setup({ releases: [draft({ body: notes })] });
    const result = f.attach();
    expect(result.status, result.stderr).toBe(0);
    expect(f.state().releases[0].body).toBe(`${notes}\n\n${f.marker()}`);
    expect(readFileSync(new URL("../deploy/release-attach.sh", import.meta.url), "utf8")).not.toMatch(/--arg body/);
  });

  it("writes nothing to a draft published between selection and the first write", () => {
    const f = setup();
    const result = f.attach({ FAKE_PUBLISH_AT_READ: "1" });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("no longer a draft; nothing written");
    expect(f.writes()).toEqual([]);
  });

  it("does not upload to a draft published between the record and the upload", () => {
    // Reads: validate, then validate again (published here), so no upload follows.
    const f = setup();
    const result = f.attach({ FAKE_PUBLISH_AT_READ: "2" });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("no longer a draft");
    expect(f.writes()).toEqual([RECORD]);
    expect(f.state().releases[0].assets).toEqual([DEB, ...SERVER]);
  });

  it.each([
    ["a changed target", { target_commitish: OTHER }, "no longer targets"],
    ["a renamed draft", { name: "v0.8.1" }, "no longer named v0.8.0"],
    ["a prerelease", { prerelease: true }, "is a prerelease"],
    ["an extra asset", { assets: [DEB, { name: "extra.zip", digest: "sha256:0" }] }, "unexpected assets"],
    ["a missing .deb", { assets: [] }, "unexpected assets"],
    [
      "another run's record",
      { body: `<!-- orrery-signed-run: 99 sha256:${"f".repeat(64)} -->` },
      "another signing run",
    ],
  ])("refuses %s before writing", (_label, over, message) => {
    const f = setup({ releases: [draft(over)] });
    const result = f.attach();
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
    expect(f.writes()).toEqual([]);
  });

  it("refuses an installer of that name with other bytes", () => {
    const f = setup({ releases: [draft({ assets: [DEB, { name: "Orrery-0.8.0-win-x64.exe", digest: "sha256:0" }] })] });
    const result = f.attach();
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("already has Orrery-0.8.0-win-x64.exe");
  });

  it("resumes an interrupted upload with the recorded run, not a newer one, through to the feed", () => {
    // The attach recorded run 100 and was interrupted before uploading. Run 200 signed the same
    // commit later (different bytes), and 300 another commit.
    const f = setup({
      artifacts: { 300: [artifact(OTHER)], 200: [artifact()], 100: [artifact()] },
      signedRuns: [300, 200, 100],
    });
    f.edit((st) => (st.releases[0].body = `Notes.\n\n${SERVER_RECORD}\n\n${f.marker(100)}\n\n${f.armMarker(100)}`));

    // Run 200's own attach (its workflow_run) is refused: the draft names 100.
    const newer = f.attachBoth({}, "200");
    expect(newer.status).not.toBe(0);
    expect(newer.stderr).toContain("another signing run");

    const reconcile = f.run(ATTACH, ["reconcile"]);
    expect(reconcile.status, reconcile.stderr).toBe(0);
    expect(f.writes()).toEqual([dispatchAttach(100)]);

    expect(f.attachBoth().status).toBe(0);
    expect(f.writes().slice(1)).toEqual([UPLOAD, UPLOAD_ARM]);

    // Nothing left to reconcile.
    f.run(ATTACH, ["reconcile"]);
    expect(f.writes()).toHaveLength(3);

    // arm64's native acceptance is recorded, then publication through the workflow's script,
    // then the feed takes exactly run 100.
    const acceptance = f.accepted();
    expect(acceptance.status, acceptance.stderr).toBe(0);
    expect(f.writes().slice(3)).toEqual([RECORD]);
    const published = f.run(ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]);
    expect(published.status, published.stderr).toBe(0);
    expect(published.stderr).toContain("Orrery-0.8.0-win-arm64.exe");
    expect(f.writes().slice(4)).toEqual([["patch", "7", "tag_name", "target_commitish", "draft", "make_latest"]]);
    const fed = f.run(FEED_AUTO, [], { EVENT: "release", RELEASE_TAG: "v0.8.0" });
    expect(fed.status, fed.stderr).toBe(0);
    expect(f.writes().at(-1)).toEqual([
      "workflow",
      "run",
      "feed-publish.yml",
      "--repo",
      "o/r",
      "--ref",
      "main",
      "-f",
      "version=0.8.0",
      "-f",
      "signed_run_id=100",
    ]);
  });

  it("attaches both installers after one record write, and a rerun writes nothing", () => {
    const f = setup();
    const first = f.attachBoth();
    expect(first.status, first.stderr).toBe(0);
    const r = f.state().releases[0];
    expect(r.assets.map((a) => a.digest)).toEqual([DEB.digest, ...SERVER.map((a) => a.digest), f.digest, f.armDigest]);
    expect(r.body).toBe(`Notes.\n\n${SERVER_RECORD}\n\n${f.marker()}\n\n${f.armMarker()}`);
    expect(f.writes()).toEqual([RECORD, UPLOAD, UPLOAD_ARM]);
    expect(f.attachBoth().status).toBe(0);
    expect(f.writes()).toHaveLength(3);
  });

  it("adds arm64 to a draft attached x64-only before #889, through reconcile", () => {
    const f = setup();
    expect(f.attach().status).toBe(0);
    expect(f.run(ATTACH, ["reconcile"]).status).toBe(0);
    expect(f.writes().at(-1)).toEqual(dispatchAttach(100));
    expect(f.attachBoth().status).toBe(0);
    expect(f.writes().slice(3)).toEqual([RECORD, UPLOAD_ARM]);
    expect(f.state().releases[0].body).toBe(`Notes.\n\n${SERVER_RECORD}\n\n${f.marker()}\n\n${f.armMarker()}`);
  });

  it("refuses an arm64 installer with other bytes or another run's arm64 record", () => {
    const other = setup({
      releases: [draft({ assets: [DEB, { name: "Orrery-0.8.0-win-arm64.exe", digest: "sha256:0" }] })],
    });
    // The x64 installer is not there yet, so arm64 alone is an unexpected set.
    expect(other.attachBoth().stderr).toContain("unexpected assets");
    const record = setup({
      releases: [draft({ body: `<!-- orrery-signed-run-arm64: 99 sha256:${"f".repeat(64)} -->` })],
    });
    const result = record.attachBoth();
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("another signing run for arm64");
    expect(record.writes()).toEqual([]);
  });

  it("selects the draft waiting for arm64 acceptance, with the asset to download", () => {
    const f = setup();
    expect(f.run(ATTACH, ["accept-select"]).stdout).toBe("");
    expect(f.attachBoth().status).toBe(0);
    const asset = f.state().releases[0].assets.findIndex((a) => a.name === "Orrery-0.8.0-win-arm64.exe");
    f.edit((st) => (st.releases[0].assets[asset].id = 4242));
    const selected = f.run(ATTACH, ["accept-select"]);
    expect(selected.status, selected.stderr).toBe(0);
    expect(selected.stdout).toBe(`id=7\nsha=${SHA}\nversion=0.8.0\ndigest=${f.armDigest}\nasset=4242\n`);
    expect(f.run(ATTACH, ["accept-select", "8"]).stdout).toBe("");
    expect(f.accept().status).toBe(0);
    const after = f.run(ATTACH, ["accept-select"]);
    expect(after.stdout).toBe("");
    expect(after.stderr).toContain("already recorded");
  });

  it("records acceptance once, only for the attached recorded arm64 bytes", () => {
    const f = setup();
    expect(f.attachBoth().status).toBe(0);
    const wrong = f.accept({}, "sha256:" + "9".repeat(64));
    expect(wrong.status).not.toBe(0);
    expect(wrong.stderr).toContain("arm64 signing record is not");
    expect(f.writes()).toHaveLength(3);
    expect(f.accept().status).toBe(0);
    expect(f.state().releases[0].body).toContain(f.acceptMarker());
    expect(f.accept().status).toBe(0);
    expect(f.writes()).toHaveLength(4);
  });

  it("refuses to record acceptance on a draft published meanwhile, or beside other bytes' acceptance", () => {
    const published = setup();
    expect(published.attachBoth().status).toBe(0);
    published.edit(() => {}); // count reads from here
    const result = published.accept({ FAKE_PUBLISH_AT_READ: "1" });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("no longer a draft");
    expect(published.writes()).toHaveLength(3);

    const other = setup();
    expect(other.attachBoth().status).toBe(0);
    other.edit((st) => (st.releases[0].body += `\n\n${other.acceptMarker(901, "sha256:" + "8".repeat(64))}`));
    const refused = other.accept();
    expect(refused.status).not.toBe(0);
    expect(refused.stderr).toContain("acceptance of other arm64 bytes");
  });

  it("refuses to publish an attached arm64 installer without its acceptance record", () => {
    const f = setup();
    expect(f.attachBoth().status).toBe(0);
    const result = f.run(ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("no single native acceptance record");
    expect(result.stderr).toContain("has no verified native acceptance");
    expect(f.state().releases[0].draft).toBe(true);
    // Acceptance of other bytes does not count either.
    f.edit((st) => (st.releases[0].body += `\n\n${f.acceptMarker(900, "sha256:" + "8".repeat(64))}`));
    expect(f.run(ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]).stderr).toContain(
      "has no verified native acceptance",
    );
  });

  it("refuses to publish an arm64 installer that is not the recorded one", () => {
    const f = setup();
    expect(f.attachBoth().status).toBe(0);
    expect(f.accept().status).toBe(0);
    f.edit(
      (st) =>
        (st.releases[0].assets.find((a) => a.name.endsWith("-win-arm64.exe")).digest = "sha256:" + "7".repeat(64)),
    );
    const result = f.run(ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("is not the one its signing run recorded");
    expect(f.state().releases[0].draft).toBe(true);
  });

  it("starts a draft with no record from the newest qualifying run", () => {
    const f = setup({
      artifacts: { 300: [artifact(OTHER)], 200: [artifact(SHA, true)], 100: [artifact()] },
      signedRuns: [300, 200, 100],
    });
    expect(f.run(ATTACH, ["reconcile"]).status).toBe(0);
    expect(f.writes()).toEqual([dispatchAttach(100)]);
  });

  it("attaches a successful signing run whose hand-off dispatch failed, through reconcile", () => {
    // windows-signed.yml's hand-off job has continue-on-error, so the run still succeeds.
    const f = setup();
    f.edit((st) => {
      st.jobs["100"] = [
        { name: "windows-signed (sign)", status: "completed", conclusion: "success" },
        { name: "dispatch the attach for this signed run", status: "completed", conclusion: "failure" },
      ];
    });
    expect(f.run(ATTACH, ["select", "100"]).stdout).toBe(
      `artifact=windows-signed-${SHA}\nsha=${SHA}\nid=7\nversion=0.8.0\n`,
    );
    const result = f.run(ATTACH, ["reconcile"]);
    expect(result.status, result.stderr).toBe(0);
    expect(f.writes()).toEqual([dispatchAttach(100)]);
  });

  it("leaves an installer attached without a record alone", () => {
    const f = setup({ releases: [draft({ assets: [DEB, { name: "Orrery-0.8.0-win-x64.exe", digest: "sha256:0" }] })] });
    const result = f.run(ATTACH, ["reconcile"]);
    expect(result.status, result.stderr).toBe(0);
    expect(result.stderr).toContain("without a signing record");
    expect(f.writes()).toEqual([]);
  });

  it("reconciles only finals, and waits while no signed run qualifies", () => {
    const f = setup({
      releases: [
        draft({ id: 1, prerelease: true }),
        draft({ id: 2, name: "v0.8.0-rc.1" }),
        draft({ id: 3, target_commitish: OTHER, name: "v0.9.0" }),
      ],
    });
    const result = f.run(ATTACH, ["reconcile"]);
    expect(result.status, result.stderr).toBe(0);
    expect(result.stderr).toContain("v0.9.0 (release 3): no qualifying signed run");
    expect(f.writes()).toEqual([]);
  });

  const accepted = (f) => ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest];

  it.each([
    ["no installer", () => {}, "is not the accepted installer"],
    ["no record", (st) => (st.releases[0].body = "Notes."), "no single signing record"],
  ])("refuses to publish a draft with %s", (_label, change, message) => {
    const f = setup();
    f.edit((st) => {
      st.releases[0].body = `Notes.\n\n<!-- orrery-signed-run: 100 sha256:${"a".repeat(64)} -->`;
      change(st);
    });
    const result = f.run(ATTACH, accepted(f));
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
    expect(f.writes()).toEqual([]);
  });

  it.each([
    [
      "changed Ubuntu bytes",
      (st) => (st.releases[0].assets[0].digest = "sha256:" + "9".repeat(64)),
      "not exactly the accepted",
    ],
    ["another source commit", (st) => (st.releases[0].target_commitish = OTHER), "no longer targets"],
    [
      "an extra asset",
      (st) => st.releases[0].assets.push({ name: "notes.txt", digest: "sha256:0" }),
      "unexpected assets",
    ],
    [
      "an older version than Latest",
      (st) => {
        st.releases.push({ ...draft({ id: 5, tag_name: "v0.9.0", name: "v0.9.0", draft: false }) });
        st.latest = 5;
      },
      "not newer than the current latest v0.9.0",
    ],
    [
      "the same version as Latest",
      (st) => {
        st.releases.push({ ...draft({ id: 5, tag_name: "v0.8.0", name: "v0.8.0", draft: false }) });
        st.latest = 5;
      },
      "not newer than the current latest v0.8.0",
    ],
    ["the tag at another commit", (st) => (st.tags["v0.8.0"] = OTHER), "already exists at"],
  ])("refuses to publish with %s", (_label, change, message) => {
    const f = setup();
    expect(f.attach().status).toBe(0);
    expect(f.x64Only().status).toBe(0);
    f.edit(change);
    const result = f.run(ATTACH, accepted(f));
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
    expect(f.writes()).toHaveLength(3);
    expect(f.state().releases.find((r) => r.id === 7).draft).toBe(true);
  });

  it.each([["releases/latest"], ["git/ref/tags/"]])("stops before writing when %s cannot be read", (path) => {
    const f = setup();
    expect(f.attach().status).toBe(0);
    expect(f.x64Only().status).toBe(0);
    const result = f.run(ATTACH, accepted(f), { FAKE_ERROR_PATH: `^${path}` });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("nothing written");
    expect(f.writes()).toHaveLength(3);
    expect(f.state().releases[0].draft).toBe(true);
  });

  it("publishes the first release when there is no Latest and no tag yet", () => {
    const f = setup();
    expect(f.attach().status).toBe(0);
    expect(f.x64Only().status).toBe(0);
    const result = f.run(ATTACH, accepted(f));
    expect(result.status, result.stderr).toBe(0);
    expect(f.state().latest).toBe(7);
  });

  it("refuses digests other than the accepted ones", () => {
    const f = setup();
    expect(f.attach().status).toBe(0);
    expect(f.x64Only().status).toBe(0);
    const result = f.run(ATTACH, ["publish", "7", "0.8.0", SHA, "sha256:" + "9".repeat(64), f.digest]);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("not exactly the accepted");
    expect(f.writes()).toHaveLength(3);
  });

  it("publishes over an older Latest after its upgrade check, and reads the accepted digests back", () => {
    const f = withLatest();
    expect(f.run(ATTACH, recordUpgrade(f)).status).toBe(0);
    const result = f.run(ATTACH, accepted(f));
    expect(result.status, result.stderr).toBe(0);
    expect(f.state().latest).toBe(7);
    expect(f.state().tags["v0.8.0"]).toBe(SHA);
  });

  // release-upgrade-check.yml: the target it checks, the record it writes, and the gate.
  const BASE_SHA = "b".repeat(40);
  const BASE_EXE = "sha256:" + "7".repeat(64);
  const upgradeRun = { ...goodRun, path: ".github/workflows/release-upgrade-check.yml" };
  const receipt = (f, { exe = f.digest, base = BASE_EXE, from = "0.7.9" } = {}) =>
    `upgrade check receipt: release 7 v0.8.0 ${SHA} ${exe} from release 5 v${from} ${BASE_SHA} ${base}`;
  const job = (name, conclusion = "success") => ({ name, status: "completed", conclusion });
  const withLatest = (runs = { 100: goodRun, 500: upgradeRun }, jobs = (f) => ({ 500: [job(receipt(f))] })) => {
    const f = setup({ runs });
    expect(f.attach().status).toBe(0);
    expect(f.x64Only().status).toBe(0);
    f.edit((st) => {
      st.releases.push({
        ...draft({
          id: 5,
          tag_name: "v0.7.9",
          name: "v0.7.9",
          draft: false,
          assets: [{ id: 50, name: "Orrery-0.7.9-win-x64.exe", digest: BASE_EXE }],
        }),
      });
      st.latest = 5;
      st.tags["v0.7.9"] = BASE_SHA;
      st.jobs = { ...st.jobs, ...jobs(f) };
    });
    return f;
  };
  const recordUpgrade = (f, run = "500", exe = f.digest, from = "0.7.9") => [
    "record-upgrade",
    "7",
    SHA,
    "0.8.0",
    run,
    exe,
    from,
  ];
  const upgradeMarker = (f, run = 500, from = "0.7.9") =>
    `<!-- orrery-upgrade-check: ${run} ${f.digest} from v${from} -->`;

  it("names the attached installer and the Latest it upgrades from, printing only output assignments", () => {
    const f = withLatest();
    const result = f.run(ATTACH, ["upgrade-target", "7"]);
    expect(result.status, result.stderr).toBe(0);
    expect(result.stdout).toBe(
      `id=7\nversion=0.8.0\nsha=${SHA}\nexe=${f.digest}\nasset=1001\nfrom=0.7.9\nfrom_id=5\nfrom_sha=${BASE_SHA}\nfrom_exe=${BASE_EXE}\n`,
    );
    expect(f.writes()).toHaveLength(3);
  });

  it("names a Latest published before the Orrery rename, under its old installer name", () => {
    const f = withLatest();
    f.edit((st) => {
      const latest = st.releases.find((r) => r.id === 5);
      latest.assets = [{ id: 50, name: "ORCA-0.7.9-win-x64.exe", digest: BASE_EXE }]; // rename-keep: a v0.8 asset name
    });
    const result = f.run(ATTACH, ["upgrade-target", "7"]);
    expect(result.status, result.stderr).toBe(0);
    expect(result.stdout).toContain(`from=0.7.9\nfrom_id=5\nfrom_sha=${BASE_SHA}\nfrom_exe=${BASE_EXE}\n`);
  });

  it.each([
    ["before its installer is attached", (f) => f, "no single signing record"],
    [
      "without a Latest release",
      (f) => {
        expect(f.attach().status).toBe(0);
        return f;
      },
      "no Latest release",
    ],
  ])("names no upgrade target %s", (_label, prepare, message) => {
    const f = prepare(setup());
    const result = f.run(ATTACH, ["upgrade-target", "7"]);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
    expect(result.stdout).toBe("");
  });

  it("records a pass once, and a newer pass replaces it", () => {
    const f = withLatest();
    expect(f.run(ATTACH, recordUpgrade(f)).status).toBe(0);
    const recorded = `Notes.\n\n${SERVER_RECORD}\n\n${f.marker()}\n\n<!-- orrery-x64-only -->`;
    expect(f.state().releases[0].body).toBe(`${recorded}\n\n${upgradeMarker(f)}`);
    expect(f.run(ATTACH, recordUpgrade(f, "501")).status).toBe(0);
    expect(f.state().releases[0].body).toBe(`${recorded}\n\n${upgradeMarker(f, 501)}`);
    expect(f.writes().slice(3)).toEqual([RECORD, RECORD]);
  });

  it.each([
    ["another installer", (f) => recordUpgrade(f, "500", "sha256:" + "9".repeat(64)), "not the checked installer"],
    [
      "a draft published meanwhile",
      (f) => {
        f.edit((st) => (st.releases[0].draft = false));
        return recordUpgrade(f);
      },
      "no longer a draft",
    ],
  ])("records nothing for %s", (_label, args, message) => {
    const f = withLatest();
    const result = f.run(ATTACH, args(f));
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
    expect(f.writes()).toHaveLength(3);
  });

  it.each([
    ["no upgrade check", () => undefined, "no single upgrade check record"],
    [
      "a check from another release",
      (f) => recordUpgrade(f, "500", f.digest, "0.7.8"),
      "not v0.7.9, the release it upgrades from",
    ],
    ["a check whose run did not pass", (f) => recordUpgrade(f, "600"), "did not pass"],
    ["a check of the signing workflow's run", (f) => recordUpgrade(f, "100"), "did not pass"],
    // A successful run whose receipt names other evidence than the notes claim.
    ["a passing run that tested another installer", (f) => recordUpgrade(f, "700"), "no successful receipt"],
    ["a passing run over another baseline installer", (f) => recordUpgrade(f, "800"), "no successful receipt"],
    ["a passing run whose receipt job failed", (f) => recordUpgrade(f, "900"), "no successful receipt"],
  ])("refuses to publish over a Latest with %s", (_label, record, message) => {
    const runs = { 100: goodRun, 500: upgradeRun, 600: { ...upgradeRun, conclusion: "failure" } };
    for (const id of [700, 800, 900]) runs[id] = upgradeRun;
    const f = withLatest(runs, (f) => ({
      500: [job(receipt(f))],
      700: [job(receipt(f, { exe: "sha256:" + "9".repeat(64) }))],
      800: [job(receipt(f, { base: "sha256:" + "6".repeat(64) }))],
      900: [job(receipt(f), "failure")],
    }));
    const args = record(f);
    if (args) expect(f.run(ATTACH, args).status).toBe(0);
    const writes = f.writes().length;
    const result = f.run(ATTACH, accepted(f));
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
    expect(f.writes()).toHaveLength(writes);
    expect(f.state().releases.find((r) => r.id === 7).draft).toBe(true);
  });

  it("refuses to publish after the Latest's installer changed since the check", () => {
    const f = withLatest();
    expect(f.run(ATTACH, recordUpgrade(f)).status).toBe(0);
    f.edit((st) => (st.releases.find((r) => r.id === 5).assets[0].digest = "sha256:" + "5".repeat(64)));
    const result = f.run(ATTACH, accepted(f));
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("no successful receipt");
    expect(f.state().releases.find((r) => r.id === 7).draft).toBe(true);
  });

  // Draft v0.7.10, with v0.7.9 and v0.7.2 published on its line and v0.8.1 Latest.
  describe("a patch of an older line, after a newer minor is Latest (#1817)", () => {
    const DEB_OLD = { name: "Orrery-0.7.10-linux-amd64.deb", digest: DEB.digest };
    const LATEST_EXE = "sha256:" + "6".repeat(64);
    const final = (id, version, digest) =>
      draft({
        id,
        tag_name: `v${version}`,
        name: `v${version}`,
        draft: false,
        published_at: "2026-11-21T22:00:00Z",
        body: "Notes.",
        assets: [{ id: id * 10, name: `Orrery-${version}-win-x64.exe`, digest }],
      });
    const receiptFor = (f, { from = "0.7.9", id = 5, sha = BASE_SHA, base = BASE_EXE } = {}) =>
      `upgrade check receipt: release 7 v0.7.10 ${SHA} ${f.digest} from release ${id} v${from} ${sha} ${base}`;
    const recordFor = (f, from = "0.7.9") => `<!-- orrery-upgrade-check: 500 ${f.digest} from v${from} -->`;
    const olderLine = ({ receipts = (f) => [job(receiptFor(f))], record = "0.7.9" } = {}) => {
      const f = setup({ runs: { 100: goodRun, 500: upgradeRun } });
      f.edit((st) => {
        st.releases = [
          draft({
            tag_name: "v0.7.10",
            name: "v0.7.10",
            body: ["Notes.", f.marker(), "<!-- orrery-x64-only -->", ...(record ? [recordFor(f, record)] : [])].join(
              "\n\n",
            ),
            assets: [DEB_OLD, { id: 71, name: "Orrery-0.7.10-win-x64.exe", digest: f.digest }],
          }),
          final(6, "0.8.1", LATEST_EXE),
          final(4, "0.7.2", "sha256:" + "4".repeat(64)),
          final(5, "0.7.9", BASE_EXE),
          { ...final(8, "0.7.11-rc.1", BASE_EXE), prerelease: true },
        ];
        st.latest = 6;
        Object.assign(st.tags, { "v0.8.1": OTHER, "v0.7.9": BASE_SHA, "v0.7.2": OTHER });
        st.jobs = { ...st.jobs, 500: receipts(f) };
      });
      return f;
    };
    const publishOld = (f, env) => f.run(ATTACH, ["publish", "7", "0.7.10", SHA, DEB.digest, f.digest], env);

    it("checks its upgrade from its own line's newest final, not from Latest", () => {
      const f = olderLine();
      const result = f.run(ATTACH, ["upgrade-target", "7"]);
      expect(result.status, result.stderr).toBe(0);
      expect(result.stdout).toContain(`from=0.7.9\nfrom_id=5\nfrom_sha=${BASE_SHA}\nfrom_exe=${BASE_EXE}\n`);
      expect(f.writes()).toEqual([]);
    });

    it("is published and tagged without becoming Latest", () => {
      const f = olderLine();
      const result = publishOld(f);
      expect(result.status, result.stderr).toBe(0);
      expect(result.stderr).toContain("Latest stays v0.8.1");
      const state = f.state();
      expect(state.releases[0]).toMatchObject({ draft: false, tag_name: "v0.7.10", make_latest: "false" });
      expect(state.tags["v0.7.10"]).toBe(SHA);
      expect(state.latest).toBe(6);
    });

    it.each([
      ["no upgrade check", { record: "" }, "no single upgrade check record"],
      ["an upgrade check from Latest", { record: "0.8.1" }, "was from v0.8.1, not v0.7.9"],
      ["an upgrade check from an older patch of its line", { record: "0.7.2" }, "was from v0.7.2, not v0.7.9"],
      [
        "a receipt that installed it over Latest",
        { receipts: (f) => [job(receiptFor(f, { from: "0.8.1", id: 6, sha: OTHER, base: LATEST_EXE }))] },
        "no successful receipt",
      ],
    ])("is refused with %s", (_label, options, message) => {
      const f = olderLine(options);
      const result = publishOld(f);
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain(message);
      expect(f.writes()).toEqual([]);
    });

    it("fails visibly if Latest did not stay where it was", () => {
      const f = olderLine();
      // Someone moves Latest by hand between the plan and the read-back.
      writeFileSync(
        join(f.root, "gh-moved"),
        `#!/usr/bin/env bash\n"${join(f.root, "gh-real")}" "$@" || exit $?\n` +
          `if [[ "$*" == *draft=false* ]]; then sed -i 's/"latest":6/"latest":5/' "$FAKE_STATE"; fi\n`,
        { mode: 0o755 },
      );
      renameSync(join(f.root, "gh"), join(f.root, "gh-real"));
      renameSync(join(f.root, "gh-moved"), join(f.root, "gh"));
      const result = publishOld(f);
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("not still v0.8.1");
    });

    const plan = (f, version, env) => f.run(ATTACH, ["publish-plan", version], env);

    it.each([
      ["a new minor", "0.9.0", "0.8.1", true],
      ["a patch of Latest's line", "0.8.2", "0.8.1", true],
      ["a patch of an older line", "0.7.10", "0.7.9", false],
      ["a later patch of an older line, by number and not by text", "0.7.12", "0.7.9", false],
    ])("rehearses %s without writing", (_label, version, from, makeLatest) => {
      const f = olderLine();
      const result = plan(f, version);
      expect(result.status, result.stderr).toBe(0);
      expect(result.stdout).toBe(`latest=0.8.1\nfrom=${from}\nmake_latest=${makeLatest}\n`);
      expect(f.writes()).toEqual([]);
    });

    it.each([
      ["the line's newest final again", "0.7.9"],
      ["a version behind its line", "0.7.3"],
      ["Latest again", "0.8.1"],
      ["an older version of Latest's line", "0.8.0"],
      ["a line with no published final", "0.6.1"],
    ])("refuses %s", (_label, version) => {
      const f = olderLine();
      const result = plan(f, version);
      expect(result.status).not.toBe(0);
      expect(result.stdout).toBe("");
      expect(result.stderr).toContain(`v${version} is not newer than the current latest v0.8.1`);
      expect(f.writes()).toEqual([]);
    });

    it("plans nothing when the releases cannot be read", () => {
      const f = olderLine();
      const result = plan(f, "0.7.10", { FAKE_ERROR_PATH: "^releases$" });
      expect(result.status).not.toBe(0);
      expect(result.stdout).toBe("");
      expect(result.stderr).toContain("could not read the releases");
      expect(publishOld(f, { FAKE_ERROR_PATH: "^releases$" }).status).not.toBe(0);
      expect(f.writes()).toEqual([]);
    });

    it("reconciles its upgrade check against its own line's newest final", () => {
      const done = olderLine();
      expect(done.run(ATTACH, ["upgrade-reconcile"]).status).toBe(0);
      expect(done.writes()).toEqual([]);
      const stale = olderLine({ record: "0.8.1" });
      expect(stale.run(ATTACH, ["upgrade-reconcile"]).status).toBe(0);
      expect(stale.writes()).toHaveLength(1);
      expect(stale.writes()[0]).toContain("release-upgrade-check.yml");
      const behind = olderLine({ record: "" });
      behind.edit((st) => st.releases.push(final(9, "0.7.10", BASE_EXE)));
      const result = behind.run(ATTACH, ["upgrade-reconcile"]);
      expect(result.status, result.stderr).toBe(0);
      expect(result.stderr).toContain("it cannot be published");
      expect(behind.writes()).toEqual([]);
    });
  });

  it("refuses to publish over a Latest with no Windows installer to upgrade from", () => {
    const f = withLatest();
    expect(f.run(ATTACH, recordUpgrade(f)).status).toBe(0);
    f.edit((st) => (st.releases.find((r) => r.id === 5).assets = []));
    const result = f.run(ATTACH, accepted(f));
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("no Windows x64 installer to upgrade from");
  });

  const publish = (f) => f.run(ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]);

  it.each([
    ["a run of another workflow", { run: { path: ".github/workflows/ci.yml" } }, "is not a successful"],
    ["a failed run", { run: { conclusion: "failure" } }, "is not a successful"],
    ["a run on another branch", { run: { head_branch: "topic" } }, "is not a successful"],
    ["evidence for another release", { evidence: { release_id: "8" } }, "release_id"],
    ["evidence for another commit", { evidence: { source_sha: OTHER } }, "source_sha"],
    ["evidence for other bytes", { evidence: { digest: "sha256:" + "8".repeat(64) } }, "digest"],
    ["evidence from another run", { evidence: { run_id: "901" } }, "run_id"],
    ["an upgrade claimed without a prior arm64 release", { evidence: { mode: "upgrade" } }, "mode"],
  ])("refuses to publish arm64 accepted by %s", (_label, over, message) => {
    const f = setup();
    expect(f.attachBoth().status).toBe(0);
    expect(f.accepted({}, over).status).toBe(0);
    const result = publish(f);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
    expect(result.stderr).toContain("has no verified native acceptance");
    expect(f.state().releases[0].draft).toBe(true);
  });

  it("refuses to publish arm64 whose acceptance run left no evidence", () => {
    const f = setup();
    expect(f.attachBoth().status).toBe(0);
    expect(f.accepted().status).toBe(0);
    f.edit((st) => (st.evidence = {}));
    expect(publish(f).stderr).toContain("no arm64-acceptance-evidence artifact");
  });

  it("requires the evidence's baseline to be the newest prior release with verified arm64 acceptance", () => {
    const prior = (id, version, digest, body) => ({
      ...draft({
        id,
        tag_name: `v${version}`,
        name: `v${version}`,
        draft: false,
        published_at: "2026-11-01T00:00:00Z",
        body: body ?? `<!-- orrery-signed-run-arm64: 700 ${digest} -->\n<!-- orrery-arm64-accepted: 800 ${digest} -->`,
      }),
      assets: [{ id: id * 10, name: `Orrery-${version}-win-arm64.exe`, digest }],
    });
    const OLD = "sha256:" + "1".repeat(64);
    const NEWER = "sha256:" + "2".repeat(64);
    const priorRun = {
      ...goodRun,
      id: 800,
      path: ".github/workflows/release-accept-arm64.yml",
      event: "workflow_run",
    };
    const setupPrior = (extra = [], run800 = priorRun) => {
      const f = setup();
      f.edit((st) => {
        st.releases.push(
          prior(3, "0.7.2", OLD),
          prior(4, "0.7.10", NEWER),
          prior(5, "0.9.0", OLD),
          prior(6, "0.7.11-rc.1", OLD),
          ...extra,
        );
        st.runs["800"] = run800;
        // The receipt job run 800 left for each prior release it accepted.
        st.jobs = {
          ...st.jobs,
          800: st.releases
            .filter((r) => r.draft === false)
            .map((r) => ({
              name: `arm64 acceptance receipt: release ${r.id} ${r.tag_name} ${r.target_commitish} ${r.assets[0].digest}`,
              status: "completed",
              conclusion: "success",
            })),
        };
      });
      expect(f.attachBoth().status).toBe(0);
      return f;
    };
    const upgradeFrom = (version, digest) => ({ evidence: { mode: "upgrade", previous: { version, digest } } });
    const fresh = setupPrior();
    expect(fresh.accepted().status).toBe(0);
    expect(publish(fresh).stderr).toContain('mode "fresh", not "upgrade"');
    const stale = setupPrior();
    expect(stale.accepted({}, upgradeFrom("0.7.2", OLD)).status).toBe(0);
    expect(publish(stale).stderr).toContain("previous");
    const right = setupPrior();
    expect(right.accepted({}, upgradeFrom("0.7.10", NEWER)).status).toBe(0);
    const published = publish(right);
    expect(published.status, published.stderr).toBe(0);
    // A newer release marked x64-only is never the baseline.
    const declined = setupPrior([prior(8, "0.7.12", OLD, "<!-- orrery-x64-only -->")]);
    expect(declined.accepted({}, upgradeFrom("0.7.10", NEWER)).status).toBe(0);
    expect(publish(declined).status, publish(declined).stderr).toBe(0);
    // A newer arm64 release without acceptance proof stops publication; it is not skipped.
    const unproven = setupPrior([prior(8, "0.7.12", OLD, `<!-- orrery-signed-run-arm64: 700 ${OLD} -->`)]);
    expect(unproven.accepted({}, upgradeFrom("0.7.10", NEWER)).status).toBe(0);
    expect(publish(unproven).stderr).toContain("upgrade baseline v0.7.12 has no verified arm64 acceptance");
    // So does a baseline whose acceptance run did not succeed on main.
    const failedRun = setupPrior([], { ...priorRun, conclusion: "failure" });
    expect(failedRun.accepted({}, upgradeFrom("0.7.10", NEWER)).status).toBe(0);
    expect(publish(failedRun).stderr).toContain("upgrade baseline v0.7.10 has no verified arm64 acceptance");
    // And a baseline whose acceptance run left no receipt for that release's installer.
    const noReceipt = setupPrior();
    noReceipt.edit((st) => (st.jobs = { 800: [] }));
    expect(noReceipt.accepted({}, upgradeFrom("0.7.10", NEWER)).status).toBe(0);
    expect(publish(noReceipt).stderr).toMatch(
      /upgrade baseline v0\.7\.10 has no verified arm64 acceptance: .*no successful job/,
    );
  });

  it("refuses to publish without arm64 unless x64-only was decided", () => {
    const f = setup();
    expect(f.attach().status).toBe(0);
    const result = publish(f);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("no x64-only decision");
  });

  it("keeps an x64-only decision: removes arm64, and attach, reconcile and accept leave it out", () => {
    const f = setup();
    expect(f.attachBoth().status).toBe(0);
    const decided = f.x64Only();
    expect(decided.status, decided.stderr).toBe(0);
    const r = f.state().releases[0];
    expect(r.assets.map((a) => a.name)).toEqual([DEB.name, ...serverNames(), "Orrery-0.8.0-win-x64.exe"]);
    expect(r.body).toContain("<!-- orrery-x64-only -->");
    const before = f.writes().length;
    expect(f.x64Only().status).toBe(0);
    expect(f.writes()).toHaveLength(before);
    // Reconcile sees nothing missing; a rerun of the attach does not bring arm64 back.
    expect(f.run(ATTACH, ["reconcile"]).status).toBe(0);
    expect(f.attachBoth().status).toBe(0);
    expect(f.writes()).toHaveLength(before);
    expect(f.state().releases[0].assets).toHaveLength(5);
    expect(f.run(ATTACH, ["accept-select"]).stdout).toBe("");
    expect(f.accept().stderr).toContain("marked x64-only");
    const published = publish(f);
    expect(published.status, published.stderr).toBe(0);
    expect(f.state().releases[0].draft).toBe(false);
  });

  it("refuses to publish an x64-only draft that still has arm64", () => {
    const f = setup();
    expect(f.attachBoth().status).toBe(0);
    f.edit((st) => (st.releases[0].body += "\n\n<!-- orrery-x64-only -->"));
    expect(publish(f).stderr).toContain("marked x64-only but still has");
  });
  describe("the signed server bundle (#876)", () => {
    const RC = "0.8.0-rc.1";
    const bundleDir = (version = "0.8.0", tag = "bundle") => {
      const dir = mkdtempSync(join(tmpdir(), "orrery-server-files-"));
      dirs.push(dir);
      const files = serverFiles(version, SHA, tag);
      for (const file of files) writeFileSync(join(dir, file.name), file.content);
      return { dir, digests: files.map((a) => a.digest), record: (run) => serverRecord(run, files) };
    };
    const bare = (over = {}) => draft({ body: "Notes.", assets: [DEB], ...over });
    const prerelease = (over = {}) =>
      draft({
        id: 9,
        name: `v${RC}`,
        tag_name: `v${RC}`,
        draft: false,
        prerelease: true,
        body: "Notes.",
        assets: [],
        ...over,
      });
    const ready = (f) => {
      expect(f.attachBoth().status).toBe(0);
      f.accepted();
    };
    const publishFinal = (f) => f.run(ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]);

    it("prints the digests and the receipt for exactly the files it is given", () => {
      const f = setup();
      const b = bundleDir();
      const result = f.run(ATTACH, ["server-receipt", "7", SHA, "0.8.0", b.dir]);
      expect(result.status, result.stderr).toBe(0);
      const receipt = serverReceipt(7, "0.8.0", SHA, serverFiles()).split(" ").at(-1);
      expect(result.stdout).toBe(`digests=${b.digests.join(" ")}\nreceipt=${receipt}\n`);
    });

    it("targets the one final draft or published prerelease at a commit on its protected line", () => {
      const f = setup({ releases: [bare(), prerelease()] });
      f.edit((st) => {
        st.onLine = [SHA];
        st.tags[`v${RC}`] = SHA;
      });
      const final = f.run(ATTACH, ["server-target", "0.8.0", SHA]);
      expect(final.status, final.stderr).toBe(0);
      // linux-arm64 starts with the 0.10 line, so nothing but linux-x64 is built for 0.8.
      expect(final.stdout).toBe("id=7\nkind=final\nbuild-linux-x64=true\nbuild-linux-arm64=false\n");
      const rc = f.run(ATTACH, ["server-target", RC, SHA]);
      expect(rc.status, rc.stderr).toBe(0);
      expect(rc.stdout).toBe("id=9\nkind=prerelease\nbuild-linux-x64=true\nbuild-linux-arm64=false\n");
    });

    it.each([
      ["a commit not on its line", () => {}, "is not on release/0.8"],
      ["an unprotected line", (st) => (st.unprotectedLine = true), "not protected as a release line"],
      ["no release of that name", (st) => (st.releases = []), "0 releases are named"],
      ["a release at another commit", (st) => (st.releases[0].target_commitish = OTHER), "no longer targets"],
      ["a published final", (st) => (st.releases[0].draft = false), "no longer a final draft"],
    ])("refuses to build for %s", (_label, change, message) => {
      const f = setup({ releases: [bare()] });
      f.edit((st) => {
        if (!message.includes("on release/")) st.onLine = [SHA];
        change(st);
      });
      const result = f.run(ATTACH, ["server-target", "0.8.0", SHA]);
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain(message);
      expect(result.stdout).toBe("");
    });

    it("uploads the three files, then records them; a rerun writes nothing", () => {
      const f = setup({ releases: [bare()] });
      const b = bundleDir();
      const first = f.run(ATTACH, ["server-attach", "7", SHA, "0.8.0", "321", b.dir]);
      expect(first.status, first.stderr).toBe(0);
      const r = f.state().releases[0];
      expect(r.assets.map((a) => a.digest)).toEqual([DEB.digest, ...b.digests]);
      expect(r.body).toBe(`Notes.\n\n${b.record(321)}`);
      expect(f.writes()).toEqual([...serverNames().map((n) => ["upload", "7", n]), RECORD]);
      expect(f.run(ATTACH, ["server-attach", "7", SHA, "0.8.0", "321", b.dir]).status).toBe(0);
      expect(f.writes()).toHaveLength(4);
    });

    it("attaches to a published prerelease whose tag is at the commit", () => {
      const f = setup({ releases: [prerelease()] });
      f.edit((st) => (st.tags[`v${RC}`] = SHA));
      const b = bundleDir(RC);
      const result = f.run(ATTACH, ["server-attach", "9", SHA, RC, "322", b.dir]);
      expect(result.status, result.stderr).toBe(0);
      expect(f.state().releases[0].assets.map((a) => a.digest)).toEqual(b.digests);
      expect(f.state().releases[0].body).toContain(b.record(322));
    });

    it("replaces only an unrecorded partial set, never a recorded bundle", () => {
      const partial = { id: 950, name: serverNames()[0], digest: "sha256:" + "9".repeat(64) };
      const f = setup({ releases: [bare({ assets: [DEB, partial] })] });
      const b = bundleDir();
      const result = f.run(ATTACH, ["server-attach", "7", SHA, "0.8.0", "323", b.dir]);
      expect(result.status, result.stderr).toBe(0);
      expect(f.writes()[0]).toEqual(["delete", "950"]);
      expect(f.state().releases[0].assets.map((a) => a.digest)).toEqual([DEB.digest, ...b.digests]);

      const other = bundleDir("0.8.0", "other bytes");
      const again = f.run(ATTACH, ["server-attach", "7", SHA, "0.8.0", "324", other.dir]);
      expect(again.status).not.toBe(0);
      expect(again.stderr).toContain("already records another server bundle");
      expect(f.state().releases[0].assets.map((a) => a.digest)).toEqual([DEB.digest, ...b.digests]);
    });

    it.each([
      ["two records", `Notes.\n\n${serverRecord(55)}\n\n${serverRecord(56)}`],
      ["a malformed record", "Notes.\n\n<!-- orrery-server-run: 55 sha256:short -->"],
    ])("touches nothing on a release with %s", (_label, body) => {
      const f = setup({ releases: [bare({ body, assets: [DEB, SERVER[0]] })] });
      const b = bundleDir();
      const result = f.run(ATTACH, ["server-attach", "7", SHA, "0.8.0", "325", b.dir]);
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("more than one or a malformed server bundle record");
      expect(f.writes()).toEqual([]);
      const reconcile = f.run(ATTACH, ["server-reconcile"]);
      expect(reconcile.stderr).toContain("fix by hand");
      expect(f.writes()).toEqual([]);
    });

    it("writes nothing to a release published between selection and the first write", () => {
      const f = setup({ releases: [bare()] });
      const b = bundleDir();
      const result = f.run(ATTACH, ["server-attach", "7", SHA, "0.8.0", "326", b.dir], { FAKE_PUBLISH_AT_READ: "1" });
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("no longer a final draft");
      expect(f.writes()).toEqual([]);
    });

    it("publishes with arm64, or x64-only, plus the server bundle's receipt", () => {
      const both = setup();
      ready(both);
      const published = publishFinal(both);
      expect(published.status, published.stderr).toBe(0);
      expect(both.state().releases[0].assets).toHaveLength(6);

      const x64 = setup();
      expect(x64.attachBoth().status).toBe(0);
      expect(x64.x64Only().status).toBe(0);
      const alone = publishFinal(x64);
      expect(alone.status, alone.stderr).toBe(0);
      expect(x64.state().releases[0].assets).toHaveLength(5);
    });

    it.each([
      [
        "no server bundle",
        (st) =>
          Object.assign(st.releases[0], {
            body: st.releases[0].body.replace(SERVER_RECORD, ""),
            assets: st.releases[0].assets.filter((a) => !a.name.startsWith("orrery-server-")),
          }),
        "and the server bundle",
      ],
      [
        "files but no record",
        (st) => (st.releases[0].body = st.releases[0].body.replace(SERVER_RECORD, "")),
        "has no server bundle record",
      ],
      ["two records", (st) => (st.releases[0].body += `\n\n${serverRecord(56)}`), "more than one or a malformed"],
      [
        "a file that differs from its record",
        (st) => (st.releases[0].assets.find((a) => a.name.endsWith(".tar.xz")).digest = "sha256:" + "8".repeat(64)),
        "do not match their record",
      ],
      [
        "a manifest for another commit",
        (st) => {
          const files = serverFiles("0.8.0", OTHER);
          st.releases[0].assets = [
            ...st.releases[0].assets.filter((a) => !a.name.startsWith("orrery-server-")),
            ...files,
          ];
          st.releases[0].body = st.releases[0].body.replace(SERVER_RECORD, serverRecord(55, files));
        },
        "is not for v0.8.0 at",
      ],
      [
        "a run for another commit",
        (st) => (st.runs["55"].display_title = `Release (server bundle) v0.8.0 at ${OTHER}`),
        "is not a successful Release (server bundle) dispatch",
      ],
      [
        "a run dispatched from a branch",
        (st) => (st.runs["55"].head_branch = "topic"),
        "is not a successful Release (server bundle) dispatch",
      ],
      [
        "a failed run",
        (st) => (st.runs["55"].conclusion = "failure"),
        "is not a successful Release (server bundle) dispatch",
      ],
      [
        "a run whose clean-host check did not pass",
        (st) => (st.jobs["55"][1].conclusion = "skipped"),
        "no successful 'stage --bundle on a clean host' job",
      ],
      ["an unknown run", (st) => delete st.runs["55"], "cannot be read"],
      [
        "a receipt for another release",
        (st) => (st.jobs["55"][2].name = serverReceipt(8)),
        "has no successful 'server bundle receipt: release 7",
      ],
      [
        "a receipt for other bytes",
        (st) => (st.jobs["55"][2].name = serverReceipt(7, "0.8.0", SHA, serverFiles("0.8.0", SHA, "other"))),
        "has no successful 'server bundle receipt: release 7",
      ],
      [
        "a receipt job that did not pass",
        (st) => (st.jobs["55"][2].conclusion = "failure"),
        "has no successful 'server bundle receipt: release 7",
      ],
    ])("refuses to publish a final with %s", (_label, change, message) => {
      const f = setup();
      ready(f);
      f.edit(change);
      const result = publishFinal(f);
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain(message);
      expect(f.state().releases[0].draft).toBe(true);
    });

    describe("the Windows server bundle (#1238, incubating)", () => {
      // The real script starts it with the 0.9 line, and these fixtures are 0.8.0 releases: the
      // publishing and attach cases run a copy whose only change is that line, beside the real
      // tools it calls.
      const early = () => {
        const root = mkdtempSync(join(tmpdir(), "orrery-win-attach-"));
        dirs.push(root);
        mkdirSync(join(root, "tools", "deploy"), { recursive: true });
        const script = readFileSync(ATTACH, "utf8");
        expect(script).toMatch(/^WIN_SERVER_FROM=0\.9\.0$/m);
        writeFileSync(
          join(root, "tools", "deploy", "release-attach.sh"),
          script.replace(/^WIN_SERVER_FROM=0\.9\.0$/m, "WIN_SERVER_FROM=0.8.0"),
        );
        symlinkSync(resolve("tools/deploy/feed-arches.js"), join(root, "tools", "deploy", "feed-arches.js"));
        symlinkSync(resolve("tools/release-lane.js"), join(root, "tools", "release-lane.js"));
        symlinkSync(resolve("tools/deploy/release-image.sh"), join(root, "tools", "deploy", "release-image.sh"));
        return join(root, "tools", "deploy", "release-attach.sh");
      };
      let WIN_ATTACH;
      beforeEach(() => (WIN_ATTACH = early()));
      const WIN_ENV = { SERVER_PLATFORM: "win-x64" };
      const winFiles = (version = "0.8.0", sha = SHA, tag = "windows") => {
        const names = ["zip", "manifest.json", "manifest.json.sigstore.json"].map(
          (ext) => `orrery-server-${version}-win-x64.${ext}`,
        );
        const archiveContent = `${tag} zip ${version}`;
        const manifestContent = JSON.stringify({
          schema: "orrery-server-bundle/1",
          version,
          sourceSha: sha,
          platform: "win-x64",
          archive: { name: names[0], sha256: sha256(archiveContent).slice(7) },
        });
        return [archiveContent, manifestContent, `${tag} sigstore bundle`].map((content, i) => ({
          id: 951 + i,
          name: names[i],
          digest: sha256(content),
          content,
        }));
      };
      const WIN = winFiles();
      const winRecord = (run = 66, files = WIN) =>
        `<!-- orrery-server-win-x64-run: ${run} ${files.map((a) => a.digest).join(" ")} -->`;
      const winReceipt = (id = 7, version = "0.8.0", sha = SHA, files = WIN) =>
        `windows server bundle receipt: release ${id} v${version} ${sha} ` +
        sha256(
          `orrery-server-receipt/1 platform=win-x64 release=${id} version=${version} sha=${sha} files=${files
            .map((a) => a.digest)
            .join(" ")}`,
        );
      const winJobs = () =>
        ["sign the manifest (keyless, GitHub OIDC)", "verify on a clean Windows host", winReceipt()].map((name) => ({
          name,
          status: "completed",
          conclusion: "success",
        }));
      const withWindows = (st) => {
        st.releases[0].assets.push(...WIN.map((file) => ({ ...file })));
        st.releases[0].body += `\n\n${winRecord()}`;
        st.runs["66"] = {
          ...serverRun(),
          path: ".github/workflows/release-server-bundle-windows.yml",
          display_title: `Release (Windows server bundle) v0.8.0 at ${SHA}`,
        };
        st.jobs["66"] = winJobs();
      };
      const winDir = () => {
        const dir = mkdtempSync(join(tmpdir(), "orrery-win-server-files-"));
        dirs.push(dir);
        for (const file of WIN) writeFileSync(join(dir, file.name), file.content);
        return dir;
      };
      const publishEarly = (f) => f.run(WIN_ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]);

      it("starts with the 0.9 line: the real script builds and writes nothing for 0.8.0", () => {
        const f = setup({ releases: [bare()] });
        f.edit((st) => (st.onLine = [SHA]));
        expect(f.run(ATTACH, ["server-target", "0.8.0", SHA], WIN_ENV).stderr).toContain(
          "before the Windows server bundle's 0.9.0 line",
        );
        expect(f.run(ATTACH, ["server-attach", "7", SHA, "0.8.0", "66", winDir()], WIN_ENV).stderr).toContain(
          "before the Windows server bundle's 0.9.0 line",
        );
        expect(f.writes()).toEqual([]);
      });

      it("binds its receipt to the platform, so it is never the Linux bundle's", () => {
        const f = setup();
        const result = f.run(ATTACH, ["server-receipt", "7", SHA, "0.8.0", winDir()], WIN_ENV);
        expect(result.status, result.stderr).toBe(0);
        expect(result.stdout).toBe(
          `digests=${WIN.map((a) => a.digest).join(" ")}\nreceipt=${winReceipt().split(" ").at(-1)}\n`,
        );
      });

      it("prints bare digests for a directory whose path has backslashes, as Windows' RUNNER_TEMP does", () => {
        // GNU sha256sum escapes a file name holding a backslash and prefixes its line with "\",
        // which broke the 0.9.0-rc.1 receipt; hashing stdin names no file at all.
        const f = setup();
        const parent = mkdtempSync(join(tmpdir(), "orrery-win-server-files-"));
        dirs.push(parent);
        const dir = join(parent, "D:\\a\\_temp");
        mkdirSync(dir);
        for (const file of WIN) writeFileSync(join(dir, file.name), file.content);
        const result = f.run(ATTACH, ["server-receipt", "7", SHA, "0.8.0", dir], WIN_ENV);
        expect(result.status, result.stderr).toBe(0);
        expect(result.stdout).toBe(
          `digests=${WIN.map((a) => a.digest).join(" ")}\nreceipt=${winReceipt().split(" ").at(-1)}\n`,
        );
      });

      it("attaches beside the Linux bundle with its own record, which neither bundle's commands mistake", () => {
        const f = setup();
        const first = f.run(WIN_ATTACH, ["server-attach", "7", SHA, "0.8.0", "66", winDir()], WIN_ENV);
        expect(first.status, first.stderr).toBe(0);
        const r = f.state().releases[0];
        expect(r.assets.map((a) => a.digest)).toEqual([
          DEB.digest,
          ...SERVER.map((a) => a.digest),
          ...WIN.map((a) => a.digest),
        ]);
        expect(r.body).toBe(`Notes.\n\n${SERVER_RECORD}\n\n${winRecord(66)}`);
        // A rerun of either bundle's attach finds its own record and writes nothing.
        const writes = f.writes().length;
        expect(f.run(WIN_ATTACH, ["server-attach", "7", SHA, "0.8.0", "66", winDir()], WIN_ENV).status).toBe(0);
        const linux = mkdtempSync(join(tmpdir(), "orrery-server-files-"));
        dirs.push(linux);
        for (const file of SERVER) writeFileSync(join(linux, file.name), file.content);
        const again = f.run(WIN_ATTACH, ["server-attach", "7", SHA, "0.8.0", "55", linux]);
        expect(again.status, again.stderr).toBe(0);
        expect(f.writes()).toHaveLength(writes);
      });

      it("publishes a final without it, or with all of it and its receipt", () => {
        const without = setup();
        ready(without);
        const alone = publishEarly(without);
        expect(alone.status, alone.stderr).toBe(0);
        expect(without.state().releases[0].assets).toHaveLength(6);

        const withIt = setup();
        ready(withIt);
        withIt.edit(withWindows);
        const both = publishEarly(withIt);
        expect(both.status, both.stderr).toBe(0);
        expect(withIt.state().releases[0].assets).toHaveLength(9);
        expect(withIt.state().releases[0].draft).toBe(false);
      });

      it.each([
        ["all of its files", () => true],
        ["only part of its files", (file) => !file.name.endsWith(".manifest.json.sigstore.json")],
      ])("removes %s left by an interrupted attach with no record, and publishes without it", (_label, keep) => {
        const f = setup();
        ready(f);
        f.edit((st) => {
          withWindows(st);
          st.releases[0].body = st.releases[0].body.replace(`\n\n${winRecord()}`, "");
          st.releases[0].assets = st.releases[0].assets.filter(
            (a) => !a.name.includes("-win-x64.") || !a.name.startsWith("orrery-server-") || keep(a),
          );
        });
        const before = f.writes().length;
        const result = publishEarly(f);
        expect(result.status, result.stderr).toBe(0);
        const r = f.state().releases[0];
        expect(r.draft).toBe(false);
        expect(r.assets.filter((a) => a.name.startsWith("orrery-server-") && a.name.includes("-win-x64."))).toEqual([]);
        expect(r.assets).toHaveLength(6);
        const deletes = f
          .writes()
          .slice(before)
          .filter((w) => w[0] === "delete");
        expect(deletes.map((w) => w[1]).sort()).toEqual(
          WIN.filter(keep)
            .map((a) => String(a.id))
            .sort(),
        );
      });

      it("removes nothing when an unrecorded Windows file changed since it was read", () => {
        const unrecorded = () => {
          const f = setup();
          ready(f);
          f.edit((st) => {
            withWindows(st);
            st.releases[0].body = st.releases[0].body.replace(`\n\n${winRecord()}`, "");
          });
          return f;
        };
        // Where the fresh read before the first delete falls: the last read of the draft before
        // that delete, in an undisturbed run.
        const probe = unrecorded();
        const before = probe.writes().length;
        expect(
          probe.run(WIN_ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, probe.digest], { FAKE_LOG_READS: "1" })
            .status,
        ).toBe(0);
        const log = probe.writes().slice(before);
        const fresh = log
          .slice(
            0,
            log.findIndex((w) => w[0] === "delete"),
          )
          .findLast((w) => w[0] === "read")[2];
        // At exactly that read a maintainer renames the zip's asset to another Windows name,
        // which every other check still accepts.
        const f = unrecorded();
        const result = f.run(WIN_ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest], {
          FAKE_RENAME_AT_READ: `${fresh}:${WIN[0].id}:${WIN[1].name}`,
        });
        expect(result.status).not.toBe(0);
        expect(result.stderr).toContain("changed since it was read; nothing removed");
        expect(f.writes().filter((w) => w[0] === "delete")).toEqual([]);
        expect(f.state().releases[0].draft).toBe(true);
      });

      it("removes nothing when the last read before a delete shows the release published", () => {
        const unrecorded = () => {
          const f = setup();
          ready(f);
          f.edit((st) => {
            withWindows(st);
            st.releases[0].body = st.releases[0].body.replace(`\n\n${winRecord()}`, "");
          });
          return f;
        };
        const probe = unrecorded();
        const before = probe.writes().length;
        expect(
          probe.run(WIN_ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, probe.digest], { FAKE_LOG_READS: "1" })
            .status,
        ).toBe(0);
        const log = probe.writes().slice(before);
        const last = log
          .slice(
            0,
            log.findIndex((w) => w[0] === "delete"),
          )
          .findLast((w) => w[0] === "read")[2];
        const f = unrecorded();
        const result = f.run(WIN_ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest], {
          FAKE_PUBLISH_DRAFT_AT_READ: String(last),
        });
        expect(result.status).not.toBe(0);
        expect(result.stderr).toContain("is no longer the final draft v0.8.0");
        expect(f.writes().filter((w) => w[0] === "delete")).toEqual([]);
        expect(
          f.state().releases[0].assets.filter((a) => a.name.startsWith("orrery-server-0.8.0-win-x64")),
        ).toHaveLength(3);
      });

      it("never removes a recorded Windows bundle, even an incomplete one", () => {
        const f = setup();
        ready(f);
        f.edit((st) => {
          withWindows(st);
          st.releases[0].assets = st.releases[0].assets.filter((a) => !a.name.endsWith("-win-x64.zip"));
        });
        const result = publishEarly(f);
        expect(result.status).not.toBe(0);
        expect(f.writes().filter((w) => w[0] === "delete")).toEqual([]);
        expect(f.state().releases[0].draft).toBe(true);
      });

      it.each([
        [
          "a record but only part of its files",
          (st) => {
            withWindows(st);
            st.releases[0].assets = st.releases[0].assets.filter((a) => !a.name.endsWith("-win-x64.zip"));
          },
          "are not exactly the accepted",
        ],
        [
          "a run whose clean Windows host check did not pass",
          (st) => {
            withWindows(st);
            st.jobs["66"][1].conclusion = "failure";
          },
          "no successful 'verify on a clean Windows host' job",
        ],
        [
          "the Linux bundle's run as its receipt",
          (st) => {
            withWindows(st);
            st.releases[0].body = st.releases[0].body.replace(winRecord(), winRecord(55));
          },
          "is not a successful Release (Windows server bundle) dispatch",
        ],
        [
          "a manifest for Linux",
          (st) => {
            withWindows(st);
            const manifest = st.releases[0].assets.find((a) => a.name.endsWith("-win-x64.manifest.json"));
            manifest.content = manifest.content.replace('"win-x64"', '"linux-x64"');
            manifest.digest = sha256(manifest.content);
            st.releases[0].body = st.releases[0].body.replace(
              winRecord(),
              winRecord(
                66,
                st.releases[0].assets.filter(
                  (a) => a.name.startsWith("orrery-server-") && a.name.includes("-win-x64."),
                ),
              ),
            );
          },
          "is not for v0.8.0 at",
        ],
      ])("refuses to publish a final with %s", (_label, change, message) => {
        const f = setup();
        ready(f);
        f.edit(change);
        const result = publishEarly(f);
        expect(result.status).not.toBe(0);
        expect(result.stderr).toContain(message);
        expect(f.state().releases[0].draft).toBe(true);
      });

      it("dispatches its own workflow for a release without its record", () => {
        const f = setup({
          releases: [bare({ draft: false, prerelease: true, name: "v0.8.0-rc.1", tag_name: "v0.8.0-rc.1" })],
        });
        const result = f.run(WIN_ATTACH, ["server-reconcile"], WIN_ENV);
        expect(result.status, result.stderr).toBe(0);
        expect(f.writes()).toEqual([
          [
            "workflow",
            "run",
            "release-server-bundle-windows.yml",
            "--repo",
            "o/r",
            "--ref",
            "main",
            "-f",
            "version=0.8.0-rc.1",
            "-f",
            `source_sha=${SHA}`,
          ],
        ]);
      });
    });

    describe("the linux-arm64 server bundle (#1858, incubating)", () => {
      // The real script starts it with the 0.10 line, and these fixtures are 0.8.0 releases: the
      // publishing and attach cases run a copy whose only change is that line, beside the real
      // tools it calls. Its jobs run in the same Release (server bundle) run as linux-x64's (55).
      const early = () => {
        const root = mkdtempSync(join(tmpdir(), "orrery-arm64-attach-"));
        dirs.push(root);
        mkdirSync(join(root, "tools", "deploy"), { recursive: true });
        const script = readFileSync(ATTACH, "utf8");
        expect(script).toMatch(/^ARM64_SERVER_FROM=0\.10\.0$/m);
        writeFileSync(
          join(root, "tools", "deploy", "release-attach.sh"),
          script
            .replace(/^ARM64_SERVER_FROM=0\.10\.0$/m, "ARM64_SERVER_FROM=0.8.0")
            .replace(/^WIN_SERVER_FROM=0\.9\.0$/m, "WIN_SERVER_FROM=0.8.0"),
        );
        symlinkSync(resolve("tools/deploy/feed-arches.js"), join(root, "tools", "deploy", "feed-arches.js"));
        symlinkSync(resolve("tools/release-lane.js"), join(root, "tools", "release-lane.js"));
        symlinkSync(resolve("tools/deploy/release-image.sh"), join(root, "tools", "deploy", "release-image.sh"));
        return join(root, "tools", "deploy", "release-attach.sh");
      };
      let ARM_ATTACH;
      beforeEach(() => (ARM_ATTACH = early()));
      const ARM_ENV = { SERVER_PLATFORM: "linux-arm64" };
      const armFiles = (version = "0.8.0", sha = SHA, tag = "arm64", platform = "linux-arm64") => {
        const names = ["tar.xz", "manifest.json", "manifest.json.sigstore.json"].map(
          (ext) => `orrery-server-${version}-linux-arm64.${ext}`,
        );
        const archiveContent = `${tag} archive ${version}`;
        const manifestContent = JSON.stringify({
          schema: "orrery-server-bundle/1",
          version,
          sourceSha: sha,
          platform,
          archive: { name: names[0], sha256: sha256(archiveContent).slice(7) },
        });
        return [archiveContent, manifestContent, `${tag} sigstore bundle`].map((content, i) => ({
          id: 961 + i,
          name: names[i],
          digest: sha256(content),
          content,
        }));
      };
      const ARM = armFiles();
      const armRecord = (run = 55, files = ARM) =>
        `<!-- orrery-server-linux-arm64-run: ${run} ${files.map((a) => a.digest).join(" ")} -->`;
      const armReceipt = (id = 7, version = "0.8.0", sha = SHA, files = ARM) =>
        `linux-arm64 server bundle receipt: release ${id} v${version} ${sha} ` +
        sha256(
          `orrery-server-receipt/1 platform=linux-arm64 release=${id} version=${version} sha=${sha} files=${files
            .map((a) => a.digest)
            .join(" ")}`,
        );
      const ARM_JOBS = [
        "sign the linux-arm64 manifest (keyless, GitHub OIDC)",
        "stage --bundle on a clean linux-arm64 host",
        armReceipt(),
      ];
      const withArm64 = (st) => {
        st.releases[0].assets.push(...ARM.map((file) => ({ ...file })));
        st.releases[0].body += `\n\n${armRecord()}`;
        st.jobs["55"].push(...ARM_JOBS.map((name) => ({ name, status: "completed", conclusion: "success" })));
      };
      const armDir = (files = ARM) => {
        const dir = mkdtempSync(join(tmpdir(), "orrery-arm64-server-files-"));
        dirs.push(dir);
        for (const file of files) writeFileSync(join(dir, file.name), file.content);
        return dir;
      };
      const publishEarly = (f) => f.run(ARM_ATTACH, ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]);
      const dispatch = (version) => [
        "workflow",
        "run",
        "release-server-bundle.yml",
        "--repo",
        "o/r",
        "--ref",
        "main",
        "-f",
        `version=${version}`,
        "-f",
        `source_sha=${SHA}`,
      ];

      it("starts with the 0.10 line: the real script builds and writes nothing for 0.8.0", () => {
        const f = setup({ releases: [bare()] });
        f.edit((st) => (st.onLine = [SHA]));
        expect(f.run(ATTACH, ["server-target", "0.8.0", SHA], ARM_ENV).stderr).toContain(
          "before the linux-arm64 server bundle's 0.10.0 line",
        );
        expect(f.run(ATTACH, ["server-attach", "7", SHA, "0.8.0", "55", armDir()], ARM_ENV).stderr).toContain(
          "before the linux-arm64 server bundle's 0.10.0 line",
        );
        expect(f.writes()).toEqual([]);
      });

      it("binds its receipt to the platform, so it is never the linux-x64 bundle's", () => {
        const f = setup();
        const result = f.run(ATTACH, ["server-receipt", "7", SHA, "0.8.0", armDir()], ARM_ENV);
        expect(result.status, result.stderr).toBe(0);
        expect(result.stdout).toBe(
          `digests=${ARM.map((a) => a.digest).join(" ")}\nreceipt=${armReceipt().split(" ").at(-1)}\n`,
        );
        expect(armReceipt().split(" ").at(-1)).not.toBe(serverReceipt(7, "0.8.0", SHA, ARM).split(" ").at(-1));
      });

      it.each([
        ["neither recorded", (st) => (st.releases[0].body = "Notes."), "true", "true"],
        ["linux-x64 recorded", () => {}, "false", "true"],
        ["both recorded", withArm64, "false", "false"],
        [
          "a malformed linux-arm64 record",
          (st) => (st.releases[0].body += "\n\n<!-- orrery-server-linux-arm64-run: 55 sha256:short -->"),
          "false",
          "true",
        ],
      ])("builds only what is not recorded yet: %s", (_label, change, x64, arm64) => {
        const f = setup();
        f.edit((st) => {
          st.onLine = [SHA];
          change(st);
        });
        const result = f.run(ARM_ATTACH, ["server-target", "0.8.0", SHA]);
        expect(result.status, result.stderr).toBe(0);
        expect(result.stdout).toBe(`id=7\nkind=final\nbuild-linux-x64=${x64}\nbuild-linux-arm64=${arm64}\n`);
      });

      it("is not built nor reconciled for a release commit that cannot assemble it, whatever its line", () => {
        // The boundary is the commit's own capability: a 0.10 line cut before #1858 reached it
        // has no linux-arm64 in its server-bundle.py, and is never dispatched for it.
        const f = setup();
        f.edit((st) => {
          st.onLine = [SHA];
          st.noArm64Commits = [SHA];
        });
        const target = f.run(ARM_ATTACH, ["server-target", "0.8.0", SHA]);
        expect(target.status, target.stderr).toBe(0);
        expect(target.stdout).toBe("id=7\nkind=final\nbuild-linux-x64=false\nbuild-linux-arm64=false\n");
        expect(target.stderr).toContain("does not assemble the linux-arm64 server bundle");
        const reconcile = f.run(ARM_ATTACH, ["server-reconcile"]);
        expect(reconcile.status, reconcile.stderr).toBe(0);
        expect(f.writes()).toEqual([]);
        // Without linux-x64's record it is still dispatched, for linux-x64 alone.
        f.edit((st) => (st.releases[0].body = "Notes."));
        const missing = f.run(ARM_ATTACH, ["server-target", "0.8.0", SHA]);
        expect(missing.stdout).toBe("id=7\nkind=final\nbuild-linux-x64=true\nbuild-linux-arm64=false\n");
        expect(f.run(ARM_ATTACH, ["server-reconcile"]).stderr).toContain("(missing: linux-x64)");
        expect(f.writes()).toEqual([dispatch("0.8.0")]);
      });

      it("attaches beside the linux-x64 bundle with its own record, which no bundle's commands mistake", () => {
        const f = setup();
        const first = f.run(ARM_ATTACH, ["server-attach", "7", SHA, "0.8.0", "55", armDir()], ARM_ENV);
        expect(first.status, first.stderr).toBe(0);
        const r = f.state().releases[0];
        expect(r.assets.map((a) => a.digest)).toEqual([
          DEB.digest,
          ...SERVER.map((a) => a.digest),
          ...ARM.map((a) => a.digest),
        ]);
        expect(r.body).toBe(`Notes.\n\n${SERVER_RECORD}\n\n${armRecord(55)}`);
        // A rerun of the arm64 or the x64 attach finds its own record and writes nothing, and the
        // Windows bundle still has none.
        const writes = f.writes().length;
        expect(f.run(ARM_ATTACH, ["server-attach", "7", SHA, "0.8.0", "55", armDir()], ARM_ENV).status).toBe(0);
        const again = f.run(ARM_ATTACH, ["server-attach", "7", SHA, "0.8.0", "55", armDir(SERVER)]);
        expect(again.status, again.stderr).toBe(0);
        expect(f.writes()).toHaveLength(writes);
        const other = f.run(
          ARM_ATTACH,
          ["server-attach", "7", SHA, "0.8.0", "56", armDir(armFiles("0.8.0", SHA, "other"))],
          ARM_ENV,
        );
        expect(other.status).not.toBe(0);
        expect(other.stderr).toContain("already records another linux-arm64 server bundle");
        expect(f.writes()).toHaveLength(writes);
      });

      it("publishes a final without it, or with all of it and its receipt", () => {
        const without = setup();
        ready(without);
        const alone = publishEarly(without);
        expect(alone.status, alone.stderr).toBe(0);
        expect(without.state().releases[0].assets).toHaveLength(6);

        const withIt = setup();
        ready(withIt);
        withIt.edit(withArm64);
        const both = publishEarly(withIt);
        expect(both.status, both.stderr).toBe(0);
        expect(withIt.state().releases[0].assets).toHaveLength(9);
        expect(withIt.state().releases[0].draft).toBe(false);
      });

      it.each([
        ["all of its files", () => true],
        ["only part of its files", (file) => !file.name.endsWith(".manifest.json.sigstore.json")],
      ])("removes %s left by an interrupted attach with no record, and publishes without it", (_label, keep) => {
        const f = setup();
        ready(f);
        f.edit((st) => {
          withArm64(st);
          st.releases[0].body = st.releases[0].body.replace(`\n\n${armRecord()}`, "");
          st.releases[0].assets = st.releases[0].assets.filter((a) => !a.name.includes("-linux-arm64.") || keep(a));
        });
        const before = f.writes().length;
        const result = publishEarly(f);
        expect(result.status, result.stderr).toBe(0);
        const r = f.state().releases[0];
        expect(r.draft).toBe(false);
        expect(r.assets.filter((a) => a.name.includes("-linux-arm64."))).toEqual([]);
        expect(r.assets).toHaveLength(6);
        const deletes = f
          .writes()
          .slice(before)
          .filter((w) => w[0] === "delete");
        expect(deletes.map((w) => w[1]).sort()).toEqual(
          ARM.filter(keep)
            .map((a) => String(a.id))
            .sort(),
        );
      });

      it.each([
        [
          "a record but only part of its files",
          (st) => {
            withArm64(st);
            st.releases[0].assets = st.releases[0].assets.filter((a) => !a.name.endsWith("-linux-arm64.tar.xz"));
          },
          "are not exactly the accepted",
        ],
        [
          "a run whose arm64 signing did not pass",
          (st) => {
            withArm64(st);
            st.jobs["55"].find((j) => j.name.startsWith("sign the linux-arm64")).conclusion = "failure";
          },
          "no successful 'sign the linux-arm64 manifest (keyless, GitHub OIDC)' job",
        ],
        [
          "a run whose clean arm64 host check did not pass",
          (st) => {
            withArm64(st);
            st.jobs["55"].find((j) => j.name === "stage --bundle on a clean linux-arm64 host").conclusion = "failure";
          },
          "no successful 'stage --bundle on a clean linux-arm64 host' job",
        ],
        [
          "only the linux-x64 receipt",
          (st) => {
            withArm64(st);
            st.jobs["55"] = st.jobs["55"].filter((j) => !j.name.startsWith("linux-arm64 server bundle receipt"));
          },
          "has no successful 'linux-arm64 server bundle receipt: release 7",
        ],
        [
          "a failed run",
          (st) => {
            withArm64(st);
            st.releases[0].body = st.releases[0].body.replace(armRecord(), armRecord(66));
            st.runs["66"] = { ...serverRun(), conclusion: "failure" };
            st.jobs["66"] = st.jobs["55"];
          },
          "is not a successful Release (server bundle) dispatch",
        ],
        [
          "a manifest for linux-x64",
          (st) => {
            const files = armFiles("0.8.0", SHA, "arm64", "linux-x64");
            withArm64(st);
            st.releases[0].assets = [
              ...st.releases[0].assets.filter((a) => !a.name.includes("-linux-arm64.")),
              ...files,
            ];
            st.releases[0].body = st.releases[0].body.replace(armRecord(), armRecord(55, files));
          },
          "is not for v0.8.0 at",
        ],
      ])("refuses to publish a final with %s", (_label, change, message) => {
        const f = setup();
        ready(f);
        f.edit(change);
        const result = publishEarly(f);
        expect(result.status).not.toBe(0);
        expect(result.stderr).toContain(message);
        expect(f.state().releases[0].draft).toBe(true);
      });

      it("publishes with every optional bundle that is complete, each checked by its own receipt", () => {
        const f = setup();
        ready(f);
        f.edit((st) => {
          withArm64(st);
          const win = ["zip", "manifest.json", "manifest.json.sigstore.json"].map((ext, i) => {
            const name = `orrery-server-0.8.0-win-x64.${ext}`;
            const content =
              i === 1
                ? JSON.stringify({
                    schema: "orrery-server-bundle/1",
                    version: "0.8.0",
                    sourceSha: SHA,
                    platform: "win-x64",
                    archive: { name: "orrery-server-0.8.0-win-x64.zip", sha256: sha256("win zip").slice(7) },
                  })
                : i === 0
                  ? "win zip"
                  : "win sig";
            return { id: 971 + i, name, digest: sha256(content), content };
          });
          st.releases[0].assets.push(...win);
          st.releases[0].body += `\n\n<!-- orrery-server-win-x64-run: 66 ${win.map((a) => a.digest).join(" ")} -->`;
          st.runs["66"] = {
            ...serverRun(),
            path: ".github/workflows/release-server-bundle-windows.yml",
            display_title: `Release (Windows server bundle) v0.8.0 at ${SHA}`,
          };
          const winReceipt =
            `windows server bundle receipt: release 7 v0.8.0 ${SHA} ` +
            sha256(
              `orrery-server-receipt/1 platform=win-x64 release=7 version=0.8.0 sha=${SHA} files=${win
                .map((a) => a.digest)
                .join(" ")}`,
            );
          st.jobs["66"] = [
            "sign the manifest (keyless, GitHub OIDC)",
            "verify on a clean Windows host",
            winReceipt,
          ].map((name) => ({ name, status: "completed", conclusion: "success" }));
        });
        const result = publishEarly(f);
        expect(result.status, result.stderr).toBe(0);
        expect(f.state().releases[0].assets).toHaveLength(12);
        expect(f.state().releases[0].draft).toBe(false);
      });

      it.each([
        ["linux-x64 recorded, linux-arm64 missing", () => {}, true],
        ["neither recorded", (st) => (st.releases[0].body = "Notes."), true],
        ["both recorded", withArm64, false],
        [
          "a malformed linux-arm64 record (left for a fix by hand)",
          (st) => (st.releases[0].body += "\n\n<!-- orrery-server-linux-arm64-run: 55 sha256:short -->"),
          false,
        ],
        [
          "linux-x64 missing beside a malformed linux-arm64 record (linux-x64 is not held by it)",
          (st) => (st.releases[0].body = "Notes.\n\n<!-- orrery-server-linux-arm64-run: 55 sha256:short -->"),
          true,
        ],
        [
          "a malformed linux-x64 record (held, as always)",
          (st) => (st.releases[0].body = "Notes.\n\n<!-- orrery-server-run: 55 sha256:short -->"),
          false,
        ],
      ])("reconciles with one dispatch of the same workflow: %s", (_label, change, dispatched) => {
        const f = setup();
        f.edit(change);
        const result = f.run(ARM_ATTACH, ["server-reconcile"]);
        expect(result.status, result.stderr).toBe(0);
        expect(f.writes()).toEqual(dispatched ? [dispatch("0.8.0")] : []);
        // The arm64 commands reconcile the same workflow, never twice.
        const again = f.run(ARM_ATTACH, ["server-reconcile"], ARM_ENV);
        expect(again.status, again.stderr).toBe(0);
        expect(f.writes()).toEqual(dispatched ? [dispatch("0.8.0"), dispatch("0.8.0")] : []);
      });

      it("refuses an unknown platform", () => {
        const f = setup();
        const result = f.run(ATTACH, ["server-receipt", "7", SHA, "0.8.0", armDir()], {
          SERVER_PLATFORM: "darwin-arm64",
        });
        expect(result.status).not.toBe(0);
        expect(result.stderr).toContain("SERVER_PLATFORM must be linux-x64, linux-arm64 or win-x64");
      });
    });

    describe("before the 0.8 line (0.7.1 keeps its approved desktop asset set)", () => {
      const V = "0.7.1";
      const deb = { id: 61, name: `Orrery-${V}-linux-amd64.deb`, digest: "sha256:" + "d".repeat(64) };
      const exe = { id: 62, name: `Orrery-${V}-win-x64.exe`, digest: "sha256:" + "e".repeat(64) };
      const final = (over = {}) =>
        draft({
          id: 71,
          name: `v${V}`,
          tag_name: `v${V}`,
          body: `Notes.\n\n<!-- orrery-signed-run: 100 ${exe.digest} -->\n\n<!-- orrery-x64-only -->`,
          assets: [deb, exe],
          ...over,
        });

      it("publishes with the installers alone: no server bundle, record or receipt", () => {
        const f = setup({ releases: [final()] });
        const result = f.run(ATTACH, ["publish", "71", V, SHA, deb.digest, exe.digest]);
        expect(result.status, result.stderr).toBe(0);
        expect(f.state().releases[0].draft).toBe(false);
        expect(f.state().releases[0].assets).toHaveLength(2);
      });

      it("treats server files on it as unexpected, and never builds, attaches or reconciles one", () => {
        const f = setup({ releases: [final({ assets: [deb, exe, ...serverFiles(V)] })] });
        f.edit((st) => (st.onLine = [SHA]));
        const result = f.run(ATTACH, ["publish", "71", V, SHA, deb.digest, exe.digest]);
        expect(result.status).not.toBe(0);
        expect(result.stderr).toContain("unexpected assets");
        expect(f.run(ATTACH, ["server-target", V, SHA]).stderr).toContain("before the server bundle's 0.8.0 line");
        const b = bundleDir(V);
        expect(f.run(ATTACH, ["server-attach", "71", SHA, V, "330", b.dir]).stderr).toContain(
          "before the server bundle's 0.8.0 line",
        );
        f.edit((st) => (st.releases = [final({ assets: [deb, exe] })]));
        expect(f.run(ATTACH, ["server-reconcile"]).status).toBe(0);
        expect(f.writes()).toEqual([]);
      });

      it("starts the bundle with the 0.8.0 release candidates", () => {
        const f = setup({
          releases: [bare({ id: 72, name: "v0.8.0-rc.1", tag_name: "v0.8.0-rc.1", draft: false, prerelease: true })],
        });
        f.edit((st) => (st.tags["v0.8.0-rc.1"] = SHA));
        expect(f.run(ATTACH, ["server-reconcile"]).status).toBe(0);
        expect(f.writes()).toHaveLength(1);
      });
    });

    it("reconciles an unrecorded patch of an older line, but nothing its line has passed (#1817)", () => {
      const published = (id, version) =>
        draft({ id, name: `v${version}`, tag_name: `v${version}`, draft: false, body: "Notes.", assets: [] });
      const rc = (id, version) => ({ ...published(id, version), prerelease: true });
      const f = setup({
        releases: [
          bare({ name: "v0.8.2", tag_name: "v0.8.2" }),
          rc(21, "0.8.2-rc.1"),
          rc(22, "0.8.1-rc.1"),
          rc(23, "0.8.0-rc.1"),
          published(24, "0.8.1"),
          published(25, "0.9.0"),
          rc(26, "0.9.0-rc.1"),
        ],
      });
      f.edit((st) => (st.latest = 25));
      const result = f.run(ATTACH, ["server-reconcile"]);
      expect(result.status, result.stderr).toBe(0);
      expect(f.writes().map((w) => w.find((a) => a.startsWith("version=")))).toEqual([
        "version=0.8.2",
        "version=0.8.2-rc.1",
      ]);
    });

    it("reconciles only unrecorded releases on a version line newer than Latest", () => {
      const f = setup({
        releases: [
          bare(),
          prerelease(),
          prerelease({ id: 10, name: "v0.7.0-rc.2", tag_name: "v0.7.0-rc.2" }),
          draft({ id: 11, name: "v0.9.0", tag_name: "v0.9.0", target_commitish: OTHER }),
          draft({ id: 5, name: "v0.7.0", tag_name: "v0.7.0", draft: false, body: "Notes.", assets: [] }),
        ],
      });
      f.edit((st) => (st.latest = 5));
      const result = f.run(ATTACH, ["server-reconcile"]);
      expect(result.status, result.stderr).toBe(0);
      const dispatch = (version, sha) => [
        "workflow",
        "run",
        "release-server-bundle.yml",
        "--repo",
        "o/r",
        "--ref",
        "main",
        "-f",
        `version=${version}`,
        "-f",
        `source_sha=${sha}`,
      ];
      expect(f.writes()).toEqual([dispatch("0.8.0", SHA), dispatch(RC, SHA)]);
    });
  });

  describe("upgrade-reconcile", () => {
    const dispatchCheck = [
      "workflow",
      "run",
      "release-upgrade-check.yml",
      "--repo",
      "o/r",
      "--ref",
      "main",
      "-f",
      "release_id=7",
    ];
    const title = "Release (upgrade check) of draft 7";

    it("dispatches the check for an attached draft without a record, once per call", () => {
      const f = withLatest();
      const result = f.run(ATTACH, ["upgrade-reconcile"]);
      expect(result.status, result.stderr).toBe(0);
      expect(f.writes().at(-1)).toEqual(dispatchCheck);
    });

    it.each([
      ["a record for this installer from the Latest", (f, st) => (st.releases[0].body += `\n\n${upgradeMarker(f)}`)],
      ["a check waiting", (_f, st) => (st.upgradeRuns = [{ display_title: title, status: "queued" }])],
      ["a check running", (_f, st) => (st.upgradeRuns = [{ display_title: title, status: "in_progress" }])],
      [
        "three runs already",
        (_f, st) => (st.upgradeRuns = Array.from({ length: 3 }, () => ({ display_title: title, status: "completed" }))),
      ],
      ["no Latest", (_f, st) => delete st.latest],
    ])("dispatches nothing with %s", (_label, change) => {
      const f = withLatest();
      f.edit((st) => change(f, st));
      const writes = f.writes().length;
      const result = f.run(ATTACH, ["upgrade-reconcile"]);
      expect(result.status, result.stderr).toBe(0);
      expect(f.writes()).toHaveLength(writes);
    });

    it("runs the check again for a record from an older Latest, and for runs of other drafts", () => {
      const f = withLatest();
      f.edit((st) => {
        st.releases[0].body += `\n\n${upgradeMarker(f, 500, "0.7.8")}`;
        st.upgradeRuns = [{ display_title: "Release (upgrade check) of draft 8", status: "in_progress" }];
      });
      expect(f.run(ATTACH, ["upgrade-reconcile"]).status).toBe(0);
      expect(f.writes().at(-1)).toEqual(dispatchCheck);
    });

    it("leaves a draft whose x64 installer is not attached to the attach", () => {
      const f = setup();
      f.edit((st) => {
        st.releases.push({ ...draft({ id: 5, tag_name: "v0.7.9", name: "v0.7.9", draft: false }) });
        st.latest = 5;
        st.releases[0].body = `Notes.\n\n${f.marker()}`;
      });
      expect(f.run(ATTACH, ["upgrade-reconcile"]).status).toBe(0);
      expect(f.writes()).toEqual([]);
    });
  });
});

describe("the server image (#1865, incubating)", () => {
  // release-image.sh starts the image with the 0.10 line; these fixtures are 0.8.0 releases, so
  // publish runs copies of both scripts whose only change is that line.
  const early = () => {
    const root = mkdtempSync(join(tmpdir(), "orrery-image-attach-"));
    dirs.push(root);
    mkdirSync(join(root, "tools", "deploy"), { recursive: true });
    const image = readFileSync(resolve("tools/deploy/release-image.sh"), "utf8");
    expect(image).toMatch(/^IMAGE_FROM=0\.10\.0$/m);
    writeFileSync(
      join(root, "tools", "deploy", "release-image.sh"),
      image.replace(/^IMAGE_FROM=0\.10\.0$/m, "IMAGE_FROM=0.8.0"),
    );
    writeFileSync(join(root, "tools", "deploy", "release-attach.sh"), readFileSync(ATTACH, "utf8"));
    symlinkSync(resolve("tools/deploy/feed-arches.js"), join(root, "tools", "deploy", "feed-arches.js"));
    symlinkSync(resolve("tools/release-lane.js"), join(root, "tools", "release-lane.js"));
    symlinkSync(
      resolve("tools/deploy/release-image-accept.sh"),
      join(root, "tools", "deploy", "release-image-accept.sh"),
    );
    return join(root, "tools", "deploy", "release-attach.sh");
  };
  const ready = () => {
    const f = setup();
    expect(f.attachBoth().status).toBe(0);
    expect(f.x64Only().status).toBe(0);
    return f;
  };
  const publishWith = (f) => f.run(early(), ["publish", "7", "0.8.0", SHA, DEB.digest, f.digest]);

  it("publishes a final without an image record: the image is optional while it incubates", () => {
    const f = ready();
    const published = publishWith(f);
    expect(published.status, published.stderr).toBe(0);
    expect(published.stderr).not.toContain("server image");
  });

  it.each([
    ["a record whose run cannot be read", `<!-- orrery-image-run: 77 sha256:${"a".repeat(64)} -->`],
    [
      "two records",
      `<!-- orrery-image-run: 77 sha256:${"a".repeat(64)} -->\n<!-- orrery-image-run: 78 sha256:${"b".repeat(64)} -->`,
    ],
    ["a malformed record", "<!-- orrery-image-run: 77 sha256:short -->"],
  ])("refuses to publish a final with %s", (_label, record) => {
    const f = ready();
    f.edit((st) => (st.releases[0].body += `\n\n${record}`));
    const before = f.writes().length;
    const result = publishWith(f);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("server image record cannot be proven");
    expect(f.writes()).toHaveLength(before);
    expect(f.state().releases[0].draft).toBe(true);
  });

  // A record release-image.sh check proves: both bundles recorded (linux-arm64's record alone
  // is read for the receipt; 0.8.0 is before its line, so publish asks for none of its files),
  // and run 77 a successful Release (server image) run with its signing, verify and receipt jobs.
  const INDEX = "sha256:" + "1".repeat(64);
  const ARM_BUNDLE = ["a", "b", "f"].map((c) => "sha256:" + c.repeat(64));
  const imageReceipt =
    `server image receipt: release 7 v0.8.0 ${SHA} ` +
    sha256(
      `orrery-image-receipt/1 release=7 version=0.8.0 sha=${SHA} index=${INDEX} bundles=${SERVER[1].digest} ${ARM_BUNDLE[1]}`,
    );
  const passed = (names) => names.map((name) => ({ name, status: "completed", conclusion: "success" }));
  // Accepted fresh: no earlier final has an image (the receipt carries the baseline's hash too).
  const ACCEPTANCE = `image acceptance receipt: release 7 v0.8.0 ${SHA} ${sha256(
    `orrery-image-acceptance/1 release=7 version=0.8.0 sha=${SHA} index=${INDEX} baseline=fresh`,
  )}`;
  const withImage = (f, notes = "", acceptance = ACCEPTANCE) =>
    f.edit((st) => {
      st.releases[0].body +=
        `\n\n<!-- orrery-server-linux-arm64-run: 56 ${ARM_BUNDLE.join(" ")} -->\n\n<!-- orrery-image-run: 77 ${INDEX} -->` +
        notes;
      st.runs[77] = {
        ...serverRun(),
        path: ".github/workflows/release-image.yml",
        display_title: `Release (server image) v0.8.0 at ${SHA}`,
      };
      st.jobs[77] = passed([
        "sign the image index (keyless, GitHub OIDC)",
        "verify on a clean runner (linux/amd64)",
        "verify on a clean runner (linux/arm64)",
        imageReceipt,
      ]);
      st.runs[88] = {
        ...serverRun(),
        path: ".github/workflows/release-accept-image.yml",
        display_title: "Release (accept image)",
      };
      st.jobs[88] = passed([acceptance]);
    });

  it("publishes a proven image once Release (accept image) accepted it (#1869)", () => {
    const f = ready();
    withImage(f, `\n\n<!-- orrery-image-accepted: 88 ${INDEX} from fresh -->`);
    const published = publishWith(f);
    expect(published.status, published.stderr).toBe(0);
    expect(published.stderr).toContain(`server image \`${INDEX}\` (accepted`);
    expect(f.state().releases[0].draft).toBe(false);
  });

  it("holds a proven image without its acceptance, or with an acceptance its run does not prove", () => {
    for (const [notes, acceptance] of [
      ["", ACCEPTANCE],
      [`\n\n<!-- orrery-image-accepted: 88 ${INDEX} from fresh -->`, ACCEPTANCE.replace("release 7", "release 8")],
    ]) {
      const f = ready();
      withImage(f, notes, acceptance);
      const before = f.writes().length;
      const result = publishWith(f);
      expect(result.status).not.toBe(0);
      expect(result.stderr).toContain("is not accepted; nothing published");
      expect(f.writes()).toHaveLength(before);
      expect(f.state().releases[0].draft).toBe(true);
    }
  });

  it("publishes without the image after the drop_image decision", () => {
    const f = ready();
    withImage(f, "\n\n<!-- orrery-image-dropped -->");
    const published = publishWith(f);
    expect(published.status, published.stderr).toBe(0);
    expect(published.stderr).not.toContain("server image `");
    expect(f.state().releases[0].draft).toBe(false);
  });
});
