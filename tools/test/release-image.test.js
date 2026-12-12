/**
 * release-image.sh (#1865) against a stateful fake `gh`: which releases an image run builds or
 * tags, the recorded bundles it builds from, the record it writes once, and the receipt check
 * Release (publish final) and the tag job rely on.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

const SCRIPT = resolve("tools/deploy/release-image.sh");
const FAKE_GH = String.raw`#!/usr/bin/env node
const fs = require("node:fs");
const { execFileSync } = require("node:child_process");
const args = process.argv.slice(2);
const log = (entry) => fs.appendFileSync(process.env.FAKE_LOG, JSON.stringify(entry) + "\n");
if (args[0] === "workflow") { log(args); process.exit(0); }
const state = JSON.parse(fs.readFileSync(process.env.FAKE_STATE, "utf8"));
const x = args.indexOf("-X");
const method = x < 0 ? "GET" : args[x + 1];
const path = args.find((a) => a.startsWith("repos/")).replace(/^repos\/o\/r\//, "");
const byId = (id) => state.releases.find((r) => String(r.id) === id);
let out, m;
if (args.includes("Accept: application/octet-stream") && (m = path.match(/^releases\/assets\/(\d+)$/))) {
  const asset = state.releases.flatMap((r) => r.assets).find((a) => String(a.id) === m[1]);
  process.stdout.write(asset.content);
  process.exit(0);
}
if ((m = path.match(/^releases\/(\d+)$/))) {
  out = byId(m[1]);
  if (out && method === "PATCH") {
    const i = args.indexOf("--input");
    Object.assign(out, JSON.parse(fs.readFileSync(args[i + 1] === "-" ? 0 : args[i + 1], "utf8")));
    log(["patch", m[1]]);
  }
} else if (/^releases(\?|$)/.test(path)) {
  out = state.releases;
} else if ((m = path.match(/^git\/ref\/tags\/(.+)$/))) {
  if (state.tags[m[1]]) out = { object: { sha: state.tags[m[1]] } };
} else if ((m = path.match(/^contents\/docker\/server\/Dockerfile\?ref=(.+)$/))) {
  if (!state.noDockerfile) out = { sha: "f".repeat(40) };
} else if ((m = path.match(/^actions\/runs\/(\d+)\/jobs/))) {
  if (state.runs[m[1]]) out = { jobs: state.jobs[m[1]] || [] };
} else if ((m = path.match(/^actions\/runs\/(\d+)$/))) {
  out = state.runs[m[1]];
} else if (path.startsWith("actions/workflows/release-image.yml/runs")) {
  out = { workflow_runs: state.active || [] };
}
if (out === undefined) { process.stderr.write("gh: Not Found (HTTP 404) " + path + "\n"); process.exit(1); }
fs.writeFileSync(process.env.FAKE_STATE, JSON.stringify(state));
const q = args.indexOf("--jq");
const json = JSON.stringify(out);
process.stdout.write(q < 0 ? json + "\n" : execFileSync("jq", ["-r", args[q + 1]], { input: json }));
`;

const SHA = "c".repeat(40);
const sha256 = (text) => "sha256:" + createHash("sha256").update(text).digest("hex");
const INDEX = "sha256:" + "1".repeat(64);
const dirs = [];
afterEach(() => dirs.splice(0).forEach((d) => rmSync(d, { recursive: true, force: true })));

let nextAsset = 500;
/** The three recorded files of one linux bundle, and its record. */
function bundle(version, platform, run = 55) {
  const stem = `orrery-server-${version}-${platform}`;
  const files = ["tar.xz", "manifest.json", "manifest.json.sigstore.json"].map((ext) => {
    const content = `${platform} ${ext} ${version}`;
    return { id: nextAsset++, name: `${stem}.${ext}`, content, digest: sha256(content) };
  });
  const token = platform === "linux-x64" ? "orrery-server-run" : `orrery-server-${platform}-run`;
  return { files, record: `<!-- ${token}: ${run} ${files.map((f) => f.digest).join(" ")} -->` };
}
function release(version, over = {}, { bundles = ["linux-x64", "linux-arm64"], image = "" } = {}) {
  const rc = version.includes("-");
  const made = bundles.map((p) => bundle(version, p));
  return {
    id: over.id ?? 7,
    name: `v${version}`,
    tag_name: `v${version}`,
    target_commitish: SHA,
    draft: !rc,
    prerelease: rc,
    published_at: rc ? "2026-12-09T00:00:00Z" : null,
    body: ["Notes.", ...made.map((b) => b.record), image].filter(Boolean).join("\n\n"),
    assets: made.flatMap((b) => b.files),
    ...over,
  };
}
const manifests = (r) =>
  ["linux-x64", "linux-arm64"].map((p) => r.assets.find((a) => a.name.endsWith(`${p}.manifest.json`)).digest).join(" ");
const receiptJob = (id, version, sha, index, bundles) =>
  `server image receipt: release ${id} v${version} ${sha} ` +
  sha256(`orrery-image-receipt/1 release=${id} version=${version} sha=${sha} index=${index} bundles=${bundles}`);
const imageRun = (version, sha = SHA, over = {}) => ({
  path: ".github/workflows/release-image.yml",
  repository: { full_name: "o/r" },
  head_repository: { full_name: "o/r" },
  event: "workflow_dispatch",
  head_branch: "main",
  status: "completed",
  conclusion: "success",
  display_title: `Release (server image) v${version} at ${sha}`,
  ...over,
});
const jobs = (names) => names.map((name) => ({ name, status: "completed", conclusion: "success" }));
const goodJobs = (r, version, index = INDEX) =>
  jobs([
    "sign the image index (keyless, GitHub OIDC)",
    "verify on a clean runner (linux/amd64)",
    "verify on a clean runner (linux/arm64)",
    receiptJob(r.id, version, SHA, index, manifests(r)),
  ]);

function setup(releases, { runs = {}, jobs: runJobs = {}, tags = {}, ...rest } = {}) {
  const root = mkdtempSync(join(tmpdir(), "orrery-release-image-"));
  dirs.push(root);
  writeFileSync(join(root, "gh"), FAKE_GH);
  chmodSync(join(root, "gh"), 0o755);
  const state = join(root, "state.json");
  writeFileSync(state, JSON.stringify({ releases, runs, jobs: runJobs, tags, ...rest }));
  writeFileSync(join(root, "log"), "");
  const run = (...args) =>
    spawnSync("bash", [SCRIPT, ...args], {
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${root}:${process.env.PATH}`,
        FAKE_STATE: state,
        FAKE_LOG: join(root, "log"),
        REPO: "o/r",
        GITHUB_STEP_SUMMARY: "",
      },
    });
  const read = () => JSON.parse(readFileSync(state, "utf8"));
  const writes = () =>
    readFileSync(join(root, "log"), "utf8")
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l));
  const outputs = (result) =>
    Object.fromEntries(
      result.stdout
        .split("\n")
        .filter(Boolean)
        .map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)]),
    );
  return { root, run, read, writes, outputs };
}

describe("target", () => {
  it("builds a final draft whose two linux bundles are recorded", () => {
    const f = setup([release("0.10.0")]);
    const result = f.run("target", "0.10.0", SHA);
    expect(result.status, result.stderr).toBe(0);
    expect(f.outputs(result)).toEqual({
      id: "7",
      kind: "final",
      published: "false",
      platforms: '["amd64","arm64"]',
      action: "build",
    });
  });

  it("builds a published release candidate whose tag points at the commit", () => {
    const f = setup([release("0.10.0-rc.1")], { tags: { "v0.10.0-rc.1": SHA } });
    expect(f.outputs(f.run("target", "0.10.0-rc.1", SHA))).toMatchObject({ kind: "prerelease", action: "build" });
  });

  it.each([
    ["before the image's line", "0.9.4", [release("0.9.4")], "before the server image's 0.10.0 line"],
    ["no linux-arm64 bundle yet", "0.10.0", [release("0.10.0", {}, { bundles: ["linux-x64"] })], "linux-arm64"],
    ["no Dockerfile at the commit", "0.10.0", [release("0.10.0")], "no docker/server/Dockerfile", true],
    [
      "a final published without an image",
      "0.10.0",
      [release("0.10.0", { draft: false })],
      "published without an image",
    ],
    [
      "a final draft already recorded",
      "0.10.0",
      [release("0.10.0", {}, { image: `<!-- orrery-image-run: 9 ${INDEX} -->` })],
      "already records its image",
    ],
    [
      "a final published without its image (drop_image, #1869)",
      "0.10.0",
      [
        release(
          "0.10.0",
          { draft: false },
          { image: `<!-- orrery-image-run: 9 ${INDEX} -->\n\n<!-- orrery-image-dropped -->` },
        ),
      ],
      "published without its image (drop_image",
    ],
  ])("does nothing for %s", (_label, version, releases, message, noDockerfile = false) => {
    const f = setup(releases, { noDockerfile, tags: { "v0.10.0": SHA } });
    const result = f.run("target", version, SHA);
    expect(result.status, result.stderr).toBe(0);
    expect(f.outputs(result).action).toBe("none");
    expect(result.stderr).toContain(message);
  });

  it("tags a published release with a recorded image", () => {
    const f = setup([release("0.10.0", { draft: false }, { image: `<!-- orrery-image-run: 9 ${INDEX} -->` })], {
      tags: { "v0.10.0": SHA },
    });
    expect(f.outputs(f.run("target", "0.10.0", SHA))).toMatchObject({ published: "true", action: "tag" });
  });

  it.each([
    ["two releases of the version", [release("0.10.0"), release("0.10.0", { id: 8 })], "2 releases"],
    ["another commit", [release("0.10.0", { target_commitish: "e".repeat(40) })], "does not target"],
    ["a draft prerelease", [release("0.10.0-rc.1", { draft: true })], "not a published prerelease"],
    [
      "a malformed image record",
      [release("0.10.0", {}, { image: "<!-- orrery-image-run: 9 sha256:bad -->" })],
      "malformed server image record",
    ],
  ])("refuses %s", (_label, releases, message) => {
    const version = releases[0].name.slice(1);
    const f = setup(releases, { tags: { [`v${version}`]: SHA } });
    const result = f.run("target", version, SHA);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
  });

  it("refuses a published prerelease whose tag points elsewhere", () => {
    const f = setup([release("0.10.0-rc.1")], { tags: { "v0.10.0-rc.1": "e".repeat(40) } });
    expect(f.run("target", "0.10.0-rc.1", SHA).stderr).toContain("does not point at");
  });
});

describe("fetch", () => {
  it("downloads both recorded bundles, each checked against its record", () => {
    const r = release("0.10.0");
    const f = setup([r]);
    const dir = join(f.root, "bundles");
    const result = f.run("fetch", "7", "0.10.0", SHA, dir);
    expect(result.status, result.stderr).toBe(0);
    expect(readdirSync(dir).sort()).toEqual(r.assets.map((a) => a.name).sort());
    expect(f.outputs(result).bundles).toBe(manifests(r));
  });

  it("refuses a file that is not the recorded one", () => {
    const r = release("0.10.0");
    r.assets[4].content = "swapped";
    const f = setup([r]);
    const result = f.run("fetch", "7", "0.10.0", SHA, join(f.root, "bundles"));
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("is not the recorded file");
  });
});

describe("record and check", () => {
  const bundles = (r) => manifests(r);

  it("binds the receipt to the release, version, commit, index and bundles", () => {
    const r = release("0.10.0");
    const f = setup([r]);
    const result = f.run("receipt", "7", "0.10.0", SHA, INDEX, bundles(r));
    expect(result.status, result.stderr).toBe(0);
    expect(`server image receipt: release 7 v0.10.0 ${SHA} ${f.outputs(result).receipt}`).toBe(
      receiptJob(7, "0.10.0", SHA, INDEX, bundles(r)),
    );
    const other = f.run("receipt", "7", "0.10.0", SHA, "sha256:" + "2".repeat(64), bundles(r));
    expect(f.outputs(other).receipt).not.toBe(f.outputs(result).receipt);
  });

  it("records once; a rerun writes nothing and another index is never recorded over it", () => {
    const f = setup([release("0.10.0")]);
    const first = f.run("record", "7", "0.10.0", SHA, "300", INDEX);
    expect(first.status, first.stderr).toBe(0);
    expect(f.read().releases[0].body).toContain(`<!-- orrery-image-run: 300 ${INDEX} -->`);
    expect(f.run("record", "7", "0.10.0", SHA, "300", INDEX).status).toBe(0);
    expect(f.writes()).toHaveLength(1);
    const other = f.run("record", "7", "0.10.0", SHA, "301", "sha256:" + "2".repeat(64));
    expect(other.status).not.toBe(0);
    expect(other.stderr).toContain("already records another server image");
    expect(f.writes()).toHaveLength(1);
    const recorded = f.run("recorded", "7", "0.10.0", SHA);
    expect(f.outputs(recorded)).toEqual({ run: "300", index: INDEX });
  });

  it("records on a final whose notes pass the command-line limit, through stdin", () => {
    // Over 200 KB of notes: past Windows' 32,767-character command line and Linux's 131,072-byte
    // single-argument limit, so `jq --arg body` fails on both (as release-attach.sh, #2172).
    const r = release("0.10.0");
    r.body = r.body.replace("Notes.", `Notes.\n${"- a long line of release notes\n".repeat(7_000)}`);
    expect(r.body.length).toBeGreaterThan(200_000);
    const before = r.body;
    const f = setup([r]);
    const result = f.run("record", "7", "0.10.0", SHA, "300", INDEX);
    expect(result.status, result.stderr).toBe(0);
    expect(f.read().releases[0].body).toBe(`${before}\n\n<!-- orrery-image-run: 300 ${INDEX} -->`);
    expect(readFileSync(SCRIPT, "utf8")).not.toMatch(/--arg body/);
  });

  it("never records on a published final", () => {
    const f = setup([release("0.10.0", { draft: false })], { tags: { "v0.10.0": SHA } });
    expect(f.run("record", "7", "0.10.0", SHA, "300", INDEX).stderr).toContain("published final");
    expect(f.writes()).toEqual([]);
  });

  it("proves a record by its run's receipt", () => {
    const r = release("0.10.0", {}, { image: `<!-- orrery-image-run: 300 ${INDEX} -->` });
    const f = setup([r], { runs: { 300: imageRun("0.10.0") }, jobs: { 300: goodJobs(r, "0.10.0") } });
    const result = f.run("check", "7", "0.10.0", SHA);
    expect(result.status, result.stderr).toBe(0);
    expect(f.outputs(result)).toEqual({ index: INDEX });
  });

  it("accepts a release with no record (optional while incubating) and ignores earlier lines", () => {
    expect(setup([release("0.10.0")]).run("check", "7", "0.10.0", SHA).stdout).toBe("index=\n");
    expect(setup([]).run("check", "7", "0.9.0", SHA).stdout).toBe("index=\n");
  });

  const recordedRelease = () => release("0.10.0", {}, { image: `<!-- orrery-image-run: 300 ${INDEX} -->` });
  it.each([
    ["a pull request's run", (st) => (st.runs[300].event = "pull_request"), "not a successful"],
    ["a run from another branch", (st) => (st.runs[300].head_branch = "feature"), "not a successful"],
    ["another workflow's run", (st) => (st.runs[300].path = ".github/workflows/docker-image.yml"), "not a successful"],
    ["a failed run", (st) => (st.runs[300].conclusion = "failure"), "not a successful"],
    [
      "a run for another commit",
      (st) => (st.runs[300].display_title = `Release (server image) v0.10.0 at ${"e".repeat(40)}`),
      "not a successful",
    ],
    ["no signing job", (st) => st.jobs[300].splice(0, 1), "sign the image index"],
    ["an arm64 verification that failed", (st) => (st.jobs[300][2].conclusion = "failure"), "linux/arm64"],
    [
      "a receipt for another index",
      (st) => (st.jobs[300][3].name = receiptJob(7, "0.10.0", SHA, "sha256:" + "2".repeat(64), "x")),
      "server image receipt",
    ],
    [
      "a receipt for other bundles",
      (st) => {
        const swapped = bundle("0.10.9", "linux-arm64", 56);
        st.releases[0].body = st.releases[0].body.replace(
          /<!-- orrery-server-linux-arm64-run: [^>]+-->/,
          swapped.record,
        );
      },
      "server image receipt",
    ],
    [
      "a record but no linux-arm64 bundle",
      (st) => (st.releases[0].body = st.releases[0].body.replace(/<!-- orrery-server-linux-arm64-run: [^>]+-->/, "")),
      "not its linux-arm64 server bundle",
    ],
    ["an unreadable run", (st) => delete st.runs[300], "cannot be read"],
  ])("refuses %s", (_label, change, message) => {
    const r = recordedRelease();
    const f = setup([r], { runs: { 300: imageRun("0.10.0") }, jobs: { 300: goodJobs(r, "0.10.0") } });
    const st = f.read();
    change(st);
    writeFileSync(join(f.root, "state.json"), JSON.stringify(st));
    const result = f.run("check", "7", "0.10.0", SHA);
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(message);
  });
});

describe("reconcile", () => {
  const dispatch = (version) => [
    "workflow",
    "run",
    "release-image.yml",
    "--repo",
    "o/r",
    "--ref",
    "main",
    "-f",
    `version=${version}`,
    "-f",
    `source_sha=${SHA}`,
  ];
  const recent = new Date(Date.now() - 86_400_000).toISOString().replace(/\.\d+Z$/, "Z");
  const old = new Date(Date.now() - 30 * 86_400_000).toISOString().replace(/\.\d+Z$/, "Z");

  it("dispatches what is missing an image or a recent tag, and nothing else", () => {
    const image = `<!-- orrery-image-run: 9 ${INDEX} -->`;
    const f = setup([
      release("0.10.0", { id: 1 }),
      release("0.10.1-rc.1", { id: 2 }),
      release("0.10.2", { id: 3 }, { bundles: ["linux-x64"] }),
      release("0.10.3", { id: 4, draft: false, published_at: recent }, { image }),
      release("0.10.4", { id: 5, draft: false, published_at: old }, { image }),
      release("0.10.5", { id: 6 }, { image }),
      release("0.9.9", { id: 9 }),
      release("0.10.6", { id: 10, draft: false, published_at: recent }),
      release(
        "0.10.7",
        { id: 11, draft: false, published_at: recent },
        { image: `${image}\n\n<!-- orrery-image-dropped -->` },
      ),
    ]);
    const result = f.run("reconcile");
    expect(result.status, result.stderr).toBe(0);
    expect(f.writes()).toEqual([dispatch("0.10.0"), dispatch("0.10.1-rc.1"), dispatch("0.10.3")]);
  });

  it("never dispatches a version whose run is still going", () => {
    const f = setup([release("0.10.0")], {
      active: [{ status: "in_progress", display_title: `Release (server image) v0.10.0 at ${SHA}` }],
    });
    expect(f.run("reconcile").status).toBe(0);
    expect(f.writes()).toEqual([]);
  });
});
