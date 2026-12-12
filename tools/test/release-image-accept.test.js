/** release-image-accept.sh (#1869) against a stateful fake `gh`: select, accept, drop and the publish gate. */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

const SCRIPT = resolve("tools/deploy/release-image-accept.sh");
const WORKFLOW = resolve(".github/workflows/release-accept-image.yml");

// Releases, runs and their jobs live in FAKE_STATE; every write is logged to FAKE_LOG.
const FAKE_GH = String.raw`#!/usr/bin/env node
const fs = require("node:fs");
const { execFileSync } = require("node:child_process");
const args = process.argv.slice(2);
const state = JSON.parse(fs.readFileSync(process.env.FAKE_STATE, "utf8"));
const x = args.indexOf("-X");
const method = x < 0 ? "GET" : args[x + 1];
const url = args.find((a) => a.startsWith("repos/"));
const path = url.replace(/^repos\/o\/r\//, "");
let out;
let m;
if ((m = path.match(/^releases\/(\d+)$/))) {
  const r = state.releases.find((r) => String(r.id) === m[1]);
  if (r && method === "PATCH") {
    const i = args.indexOf("--input");
    Object.assign(r, JSON.parse(fs.readFileSync(args[i + 1] === "-" ? 0 : args[i + 1], "utf8")));
    fs.appendFileSync(process.env.FAKE_LOG, JSON.stringify(["patch", m[1]]) + "\n");
  }
  out = r;
} else if (/^releases(\?|$)/.test(path)) {
  out = state.releases;
} else if ((m = path.match(/^commits\/(.+)$/))) {
  const r = state.releases.find((r) => r.tag_name === m[1] && !r.draft);
  if (r) out = { sha: r.target_commitish };
} else if ((m = path.match(/^actions\/runs\/(\d+)\/jobs/))) {
  if (state.runs[m[1]]) out = { jobs: state.runs[m[1]].jobs || [] };
} else if ((m = path.match(/^actions\/runs\/(\d+)$/))) {
  out = state.runs[m[1]];
}
if (out === undefined) { process.stderr.write("gh: Not Found (HTTP 404) " + path + "\n"); process.exit(1); }
fs.writeFileSync(process.env.FAKE_STATE, JSON.stringify(state));
const json = JSON.stringify(out);
const q = args.indexOf("--jq");
process.stdout.write(q < 0 ? json + "\n" : execFileSync("jq", ["-r", args[q + 1]], { input: json }));
`;

const sha = (c) => c.repeat(40);
const digest = (c) => "sha256:" + c.repeat(64);
const WF = ".github/workflows/release-accept-image.yml";
// The baseline an acceptance upgraded from, as records name it.
const FRESH = "fresh";
const BASE_090 = `v0.9.0 ${"a".repeat(40)} sha256:${"1".repeat(64)}`;
const receiptHash = (id, v, s, d, b) =>
  "sha256:" +
  createHash("sha256")
    .update(`orrery-image-acceptance/1 release=${id} version=${v} sha=${s} index=${d} baseline=${b}`)
    .digest("hex");
const receipt = (id, v, s, d, b) => `image acceptance receipt: release ${id} v${v} ${s} ${receiptHash(id, v, s, d, b)}`;
const acceptRun = (id, v, s, d, b, over = {}) => ({
  path: WF,
  repository: { full_name: "o/r" },
  head_repository: { full_name: "o/r" },
  head_branch: "main",
  event: "workflow_dispatch",
  status: "completed",
  conclusion: "success",
  jobs: [{ name: receipt(id, v, s, d, b), status: "completed", conclusion: "success" }],
  ...over,
});
const imageRecord = (run, d) => `<!-- orrery-image-run: ${run} ${d} -->`;
const acceptedRecord = (run, d, b) => `<!-- orrery-image-accepted: ${run} ${d} from ${b} -->`;

// Over 200 KB of release notes, for the bodies that must not go through argv.
const LONG_NOTES = `notes\n${"- a long line of release notes\n".repeat(7_000)}`;

const dirs = [];
afterEach(() => dirs.splice(0).forEach((d) => rmSync(d, { recursive: true, force: true })));

function setup(state) {
  const dir = mkdtempSync(join(tmpdir(), "image-accept-"));
  dirs.push(dir);
  writeFileSync(join(dir, "gh"), FAKE_GH);
  chmodSync(join(dir, "gh"), 0o755);
  writeFileSync(join(dir, "state.json"), JSON.stringify({ runs: {}, ...state }));
  writeFileSync(join(dir, "log"), "");
  const run = (...args) =>
    spawnSync("bash", [SCRIPT, ...args], {
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${dir}:${process.env.PATH}`,
        REPO: "o/r",
        GH_TOKEN: "x",
        GITHUB_STEP_SUMMARY: "",
        FAKE_STATE: join(dir, "state.json"),
        FAKE_LOG: join(dir, "log"),
      },
    });
  const read = () => JSON.parse(readFileSync(join(dir, "state.json"), "utf8"));
  const writes = () => readFileSync(join(dir, "log"), "utf8").trim().split("\n").filter(Boolean);
  return { run, read, writes };
}

// v0.9.0 published with an accepted image; v0.9.1 a final draft with a recorded image.
function releases({ draftBody, publishedBody, publishedRun } = {}) {
  return {
    releases: [
      {
        id: 10,
        name: "v0.9.0",
        tag_name: "v0.9.0",
        draft: false,
        prerelease: false,
        target_commitish: sha("a"),
        body: publishedBody ?? `notes\n${imageRecord(1, digest("1"))}\n${acceptedRecord(2, digest("1"), FRESH)}`,
      },
      {
        id: 11,
        name: "v0.9.1-rc.1",
        tag_name: "v0.9.1-rc.1",
        draft: false,
        prerelease: true,
        target_commitish: sha("b"),
        body: imageRecord(3, digest("3")),
      },
      {
        id: 12,
        name: "v0.9.1",
        tag_name: "untagged-1",
        draft: true,
        prerelease: false,
        target_commitish: sha("c"),
        body: draftBody ?? `notes\n${imageRecord(4, digest("4"))}`,
      },
    ],
    runs: { 2: publishedRun ?? acceptRun(10, "0.9.0", sha("a"), digest("1"), FRESH) },
  };
}
const outputs = (stdout) =>
  Object.fromEntries(
    stdout
      .trim()
      .split("\n")
      .map((l) => l.split("=")),
  );

describe("select", () => {
  it("picks the final draft with a recorded image, and the newest earlier final with an accepted image", () => {
    const { run } = setup(releases());
    const r = run("select");
    expect(r.status, r.stderr).toBe(0);
    expect(outputs(r.stdout)).toEqual({
      id: "12",
      sha: sha("c"),
      version: "0.9.1",
      digest: digest("4"),
      previous: "0.9.0",
      previous_sha: sha("a"),
      previous_digest: digest("1"),
      baseline: BASE_090,
      receipt: receiptHash(12, "0.9.1", sha("c"), digest("4"), BASE_090),
    });
  });

  it("is a fresh acceptance when no earlier final has an image", () => {
    const { run } = setup(releases({ publishedBody: "notes" }));
    const o = outputs(run("select").stdout);
    expect([o.id, o.previous, o.previous_digest, o.baseline]).toEqual(["12", "", "", FRESH]);
    expect(o.receipt).toBe(receiptHash(12, "0.9.1", sha("c"), digest("4"), FRESH));
  });

  it("skips an earlier final that published without its image", () => {
    const { run } = setup(releases({ publishedBody: `${imageRecord(1, digest("1"))}\n<!-- orrery-image-dropped -->` }));
    expect(outputs(run("select").stdout).previous).toBe("");
  });

  it("stops instead of a fresh acceptance when the baseline's acceptance cannot be verified", () => {
    const { run } = setup(releases({ publishedRun: acceptRun(10, "0.9.0", sha("a"), digest("9"), FRESH) }));
    const r = run("select");
    expect(r.status).not.toBe(0);
    expect(r.stdout).toBe("");
    expect(r.stderr).toMatch(/no verified acceptance/);
  });

  it("selects nothing once accepted from the current baseline, without an image, or after a drop decision", () => {
    for (const draftBody of [
      `${imageRecord(4, digest("4"))}\n${acceptedRecord(5, digest("4"), BASE_090)}`,
      "notes",
      `${imageRecord(4, digest("4"))}\n<!-- orrery-image-dropped -->`,
    ]) {
      const r = setup(releases({ draftBody })).run("select");
      expect(r.status, r.stderr).toBe(0);
      expect(r.stdout).toBe("");
    }
  });

  it("selects a draft again when its acceptance is from an older baseline", () => {
    const r = setup(
      releases({ draftBody: `${imageRecord(4, digest("4"))}\n${acceptedRecord(5, digest("4"), FRESH)}` }),
    ).run("select");
    expect(r.status, r.stderr).toBe(0);
    expect(outputs(r.stdout)).toMatchObject({ id: "12", previous: "0.9.0", baseline: BASE_090 });
    expect(r.stderr).toMatch(/is from fresh, but the upgrade baseline is now v0\.9\.0/);
  });

  it("refuses a draft with two image records", () => {
    const r = setup(releases({ draftBody: `${imageRecord(4, digest("4"))}\n${imageRecord(6, digest("6"))}` })).run(
      "select",
    );
    expect(r.status).not.toBe(0);
  });
});

describe("accept", () => {
  it("records the acceptance with its baseline once, and a rerun writes nothing", () => {
    const { run, read, writes } = setup(releases());
    const args = ["accept", "12", sha("c"), "0.9.1", "7", digest("4"), BASE_090];
    expect(run(...args).status).toBe(0);
    expect(read().releases[2].body).toContain(acceptedRecord(7, digest("4"), BASE_090));
    expect(run(...args).status).toBe(0);
    expect(writes()).toHaveLength(1);
  });

  it("refuses other bytes, a moved draft, a published release and a drop decision", () => {
    const accept = (f, ...args) => f.run("accept", ...args, BASE_090).status;
    expect(accept(setup(releases()), "12", sha("c"), "0.9.1", "7", digest("5"))).not.toBe(0);
    expect(accept(setup(releases()), "12", sha("d"), "0.9.1", "7", digest("4"))).not.toBe(0);
    expect(accept(setup(releases()), "10", sha("a"), "0.9.0", "7", digest("1"))).not.toBe(0);
    const dropped = setup(releases({ draftBody: `${imageRecord(4, digest("4"))}\n<!-- orrery-image-dropped -->` }));
    expect(accept(dropped, "12", sha("c"), "0.9.1", "7", digest("4"))).not.toBe(0);
    expect(dropped.writes()).toHaveLength(0);
  });

  it("refuses a run whose baseline is no longer the current one, writing nothing", () => {
    const f = setup(releases());
    const r = f.run("accept", "12", sha("c"), "0.9.1", "7", digest("4"), FRESH);
    expect(r.status).not.toBe(0);
    expect(r.stderr).toMatch(/upgraded from fresh, but v0\.9\.1's baseline is now v0\.9\.0/);
    expect(f.writes()).toHaveLength(0);
    expect(f.run("accept", "12", sha("c"), "0.9.1", "7", digest("4"), "v0.9.0 nonsense").status).not.toBe(0);
  });

  it("records the acceptance on a final whose notes pass the command-line limit, through stdin", () => {
    // Over 200 KB of notes: past Windows' 32,767-character command line and Linux's 131,072-byte
    // single-argument limit, so `jq --arg body` fails on both (as release-attach.sh, #2172).
    const draftBody = `${LONG_NOTES}\n${imageRecord(4, digest("4"))}`;
    const f = setup(releases({ draftBody }));
    const r = f.run("accept", "12", sha("c"), "0.9.1", "7", digest("4"), BASE_090);
    expect(r.status, r.stderr).toBe(0);
    expect(f.read().releases[2].body).toBe(`${draftBody}\n\n${acceptedRecord(7, digest("4"), BASE_090)}`);
    expect(readFileSync(SCRIPT, "utf8")).not.toMatch(/--arg body/);
  });

  it("replaces a stale acceptance instead of keeping two", () => {
    const f = setup(
      releases({ draftBody: `notes\n${imageRecord(4, digest("4"))}\n${acceptedRecord(5, digest("4"), FRESH)}` }),
    );
    const r = f.run("accept", "12", sha("c"), "0.9.1", "7", digest("4"), BASE_090);
    expect(r.status, r.stderr).toBe(0);
    const body = f.read().releases[2].body;
    expect(body).toContain(acceptedRecord(7, digest("4"), BASE_090));
    expect(body).not.toContain(acceptedRecord(5, digest("4"), FRESH));
    expect(body).toContain(imageRecord(4, digest("4")));
  });
});

describe("drop", () => {
  it("records the decision on a final draft and removes nothing", () => {
    const { run, read } = setup(releases());
    const r = run("drop", "12");
    expect(r.status, r.stderr).toBe(0);
    const body = read().releases[2].body;
    expect(body).toContain("<!-- orrery-image-dropped -->");
    expect(body).toContain(imageRecord(4, digest("4")));
  });

  it("records the decision on a final whose notes pass the command-line limit, through stdin", () => {
    const draftBody = `${LONG_NOTES}\n${imageRecord(4, digest("4"))}`;
    const f = setup(releases({ draftBody }));
    const r = f.run("drop", "12");
    expect(r.status, r.stderr).toBe(0);
    expect(f.read().releases[2].body).toBe(`${draftBody}\n\n<!-- orrery-image-dropped -->`);
  });

  it("refuses a published release or a prerelease", () => {
    expect(setup(releases()).run("drop", "10").status).not.toBe(0);
    expect(setup(releases()).run("drop", "11").status).not.toBe(0);
  });
});

describe("check (the publish gate)", () => {
  const accepted = (over) => {
    const state = releases({
      draftBody: `${imageRecord(4, digest("4"))}\n${acceptedRecord(7, digest("4"), BASE_090)}`,
    });
    state.runs[7] = acceptRun(12, "0.9.1", sha("c"), digest("4"), BASE_090, over);
    return state;
  };
  const check = (state) => setup(state).run("check", "12", "0.9.1", sha("c"));

  it("passes a recorded image with a verified acceptance", () => {
    const r = check(accepted());
    expect(r.status, r.stderr).toBe(0);
    expect(outputs(r.stdout)).toEqual({ image: "accepted", digest: digest("4") });
  });

  it("passes a scheduled acceptance run", () => {
    expect(check(accepted({ event: "schedule" })).status).toBe(0);
  });

  it("passes without an image, and with a drop decision", () => {
    expect(outputs(check(releases({ draftBody: "notes" })).stdout)).toEqual({ image: "none" });
    expect(
      outputs(check(releases({ draftBody: `${imageRecord(4, digest("4"))}\n<!-- orrery-image-dropped -->` })).stdout),
    ).toEqual({ image: "dropped" });
  });

  it("holds a recorded image without an acceptance", () => {
    const r = check(releases());
    expect(r.status).not.toBe(0);
    expect(r.stderr).toMatch(/drop_image/);
  });

  it("holds an acceptance that is not proven by its run", () => {
    for (const over of [
      { conclusion: "failure" },
      { head_branch: "feature" },
      { path: ".github/workflows/other.yml" },
      { event: "pull_request" },
      { repository: { full_name: "fork/r" } },
      {
        jobs: [
          { name: receipt(12, "0.9.1", sha("c"), digest("5"), BASE_090), status: "completed", conclusion: "success" },
        ],
      },
      {
        jobs: [
          { name: receipt(12, "0.9.1", sha("c"), digest("4"), BASE_090), status: "completed", conclusion: "failure" },
        ],
      },
      // The receipt of another baseline than the record says.
      {
        jobs: [
          { name: receipt(12, "0.9.1", sha("c"), digest("4"), FRESH), status: "completed", conclusion: "success" },
        ],
      },
    ])
      expect(check(accepted(over)).status, JSON.stringify(over)).not.toBe(0);
  });

  it("holds an acceptance of other bytes", () => {
    const state = releases({
      draftBody: `${imageRecord(4, digest("4"))}\n${acceptedRecord(7, digest("5"), BASE_090)}`,
    });
    state.runs[7] = acceptRun(12, "0.9.1", sha("c"), digest("5"), BASE_090);
    expect(check(state).status).not.toBe(0);
  });

  it("holds an acceptance whose baseline a newly eligible prior final made stale, until it is accepted again", () => {
    // v0.9.1 was accepted fresh, while v0.9.0 had no image yet. Then v0.9.0's image was recorded
    // and accepted (published with it): it is now the newest earlier final with an image.
    const stale = releases({ draftBody: `${imageRecord(4, digest("4"))}\n${acceptedRecord(7, digest("4"), FRESH)}` });
    stale.runs[7] = acceptRun(12, "0.9.1", sha("c"), digest("4"), FRESH);
    const f = setup(stale);
    const held = f.run("check", "12", "0.9.1", sha("c"));
    expect(held.status).not.toBe(0);
    expect(held.stdout).toBe("");
    expect(held.stderr).toMatch(/upgraded from fresh, but its upgrade baseline is now v0\.9\.0 .*accepts it again/);
    // Retryable: the next acceptance run selects the draft again, from the new baseline ...
    const selected = f.run("select");
    expect(outputs(selected.stdout)).toMatchObject({ id: "12", baseline: BASE_090 });
    // ... records over the stale acceptance, and the gate then passes.
    expect(f.run("accept", "12", sha("c"), "0.9.1", "8", digest("4"), BASE_090).status).toBe(0);
    const state = f.read();
    state.runs[8] = acceptRun(12, "0.9.1", sha("c"), digest("4"), BASE_090);
    const passed = setup(state).run("check", "12", "0.9.1", sha("c"));
    expect(passed.status, passed.stderr).toBe(0);
    expect(outputs(passed.stdout)).toEqual({ image: "accepted", digest: digest("4") });
  });

  it("holds an acceptance from a baseline that is not an earlier final's accepted image", () => {
    const other = `v0.9.0 ${sha("a")} ${digest("9")}`;
    const state = releases({ draftBody: `${imageRecord(4, digest("4"))}\n${acceptedRecord(7, digest("4"), other)}` });
    state.runs[7] = acceptRun(12, "0.9.1", sha("c"), digest("4"), other);
    expect(check(state).status).not.toBe(0);
  });
});

describe("release-accept-image.yml", () => {
  const text = readFileSync(WORKFLOW, "utf8");

  it("names its record job as the receipt the gate checks", () => {
    expect(text).toContain(
      'name: "image acceptance receipt: release ${{ needs.select.outputs.id }} v${{ needs.select.outputs.version }} ${{ needs.select.outputs.sha }} ${{ needs.select.outputs.receipt }}"',
    );
    expect(text).toContain(
      'run: bash tools/deploy/release-image-accept.sh accept "$ID" "$SHA" "$VERSION" "$GITHUB_RUN_ID" "$DIGEST" "$BASELINE"',
    );
    for (const b of [FRESH, BASE_090])
      expect(setup({ releases: [] }).run("receipt-name", "1", "2.0.0", sha("a"), digest("1"), b).stdout.trim()).toBe(
        receipt(1, "2.0.0", sha("a"), digest("1"), b),
      );
  });

  it("pins every action by commit SHA and writes drafts only in the shared queue", () => {
    for (const [, ref] of text.matchAll(/uses: ([^\s]+)/g)) expect(ref).toMatch(/@[0-9a-f]{40}$/);
    const writers = text
      .split(/\n {2}(?=[a-z-]+:\n)/)
      .filter((job) => /contents: write/.test(job) && /release-image-accept\.sh (accept|drop)/.test(job));
    expect(writers).toHaveLength(2);
    for (const job of writers) expect(job).toMatch(/group: release-draft-writes/);
  });

  it("runs on both architectures from GitHub-hosted runners, the self-test too", () => {
    expect(text).toMatch(/runner: ubuntu-24\.04\n/);
    expect(text).toMatch(/runner: ubuntu-24\.04-arm\n/);
    const selfTest = text.slice(text.indexOf("\n  self-test:"));
    expect(selfTest).toContain("name: accept-image.sh against an image of this commit (linux/${{ matrix.arch }})");
    expect(selfTest).toMatch(/runner: ubuntu-24\.04\n\s+arch: amd64/);
    expect(selfTest).toMatch(/runner: ubuntu-24\.04-arm\n\s+arch: arm64/);
  });
});
