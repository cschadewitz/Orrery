/** A release body keeps GitHub's generated pull request list only when it fits (release-publish.yml). */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";
import { CREATION_BUDGET, RELEASE_BODY_LIMIT, fitReleaseNotes } from "../release-notes-fit.js";

const opts = { repo: "owner/repo", version: "0.9.0" };
const compare = "**Full Changelog**: https://github.com/owner/repo/compare/v0.8.2...v0.9.0";
const list = (chars) => `## What's Changed\n${"* a merged pull request\n".repeat(Math.ceil(chars / 24))}\n${compare}`;
const notes = (chars) => `## 0.9.0 - 2026-12-11\n\n${"- an authored line of notes\n".repeat(Math.ceil(chars / 28))}`;

describe("fitReleaseNotes", () => {
  it("keeps generation on when the notes and the list fit", () => {
    const authored = notes(20_000);
    expect(fitReleaseNotes(authored, list(10_000), opts)).toEqual({ generate: true, body: authored });
  });

  it("turns generation off at 0.9.0's sizes, keeping the authored notes whole and the compare link", () => {
    const authored = notes(91_401);
    const { generate, body } = fitReleaseNotes(authored, list(51_583), opts);
    expect(generate).toBe(false);
    expect(body.startsWith(authored.replace(/\n*$/, ""))).toBe(true);
    expect(body.trimEnd().endsWith(compare)).toBe(true);
    expect([...body].length).toBeLessThanOrEqual(CREATION_BUDGET);
  });

  it("uses the list's last compare link, and a commits link when the list has none", () => {
    expect(fitReleaseNotes(notes(90_000), "* only pull requests\n".repeat(2_000), opts).body.trimEnd()).toMatch(
      /\*\*Full Changelog\*\*: https:\/\/github\.com\/owner\/repo\/commits\/v0\.9\.0$/,
    );
  });

  it("refuses authored notes that cannot fit, naming the sizes, instead of a generic 422", () => {
    expect(() => fitReleaseNotes(notes(RELEASE_BODY_LIMIT + 10), list(100), opts)).toThrow(
      /authored release notes for v0\.9\.0 are \d+ characters.*125000/,
    );
  });

  it("counts characters, not UTF-16 units", () => {
    const authored = "✓🦊".repeat(40_000); // 80,000 characters, 120,000 UTF-16 units
    expect(fitReleaseNotes(authored, list(30_000), opts).generate).toBe(true);
  });
});

describe("the command line the workflow runs", () => {
  const dir = mkdtempSync(join(tmpdir(), "notes-fit-"));
  afterAll(() => rmSync(dir, { recursive: true, force: true }));
  const run = (authored, generated) => {
    writeFileSync(join(dir, "notes.md"), authored);
    writeFileSync(join(dir, "generated.md"), generated);
    const out = spawnSync(
      process.execPath,
      [
        fileURLToPath(new URL("../release-notes-fit.js", import.meta.url)),
        join(dir, "notes.md"),
        join(dir, "generated.md"),
      ],
      { encoding: "utf8", env: { ...process.env, REPO: "owner/repo", VERSION: "0.9.0" } },
    );
    return { ...out, notes: readFileSync(join(dir, "notes.md"), "utf8") };
  };

  it("prints generate=true and leaves the notes alone under budget", () => {
    const out = run(notes(1_000), list(1_000));
    expect([out.status, out.stdout.trim(), out.notes]).toEqual([0, "generate=true", notes(1_000)]);
  });

  it("prints generate=false and appends the compare link over budget", () => {
    const out = run(notes(91_401), list(51_583));
    expect([out.status, out.stdout.trim()]).toEqual([0, "generate=false"]);
    expect(out.notes.trimEnd().endsWith(compare)).toBe(true);
  });

  it("fails with a clear error when the authored notes alone are too long", () => {
    const out = run(notes(RELEASE_BODY_LIMIT + 10), list(100));
    expect(out.status).toBe(1);
    expect(out.stderr).toMatch(/::error::the authored release notes for v0\.9\.0/);
  });
});

describe("release-publish.yml", () => {
  const text = readFileSync(new URL("../../.github/workflows/release-publish.yml", import.meta.url), "utf8");
  it("runs the check from the workflow's own commit, so a line cut before it is covered", () => {
    expect(text).toMatch(
      /ref: \$\{\{ github\.workflow_sha \}\}\n\s+path: \.release-tools\n\s+sparse-checkout: tools\/release-notes-fit\.js/,
    );
    expect(text).toContain("node .release-tools/tools/release-notes-fit.js /tmp/notes.md /tmp/generated.md");
  });
  it("passes the decision to both the final draft and the prerelease", () => {
    expect(text).toContain("generate_release_notes: $generate");
    expect(text).toContain('$([ "$generate" = true ] && echo --generate-notes)');
    expect(text).not.toMatch(/generate_release_notes: true|^\s+--generate-notes \\$/m);
  });
});
