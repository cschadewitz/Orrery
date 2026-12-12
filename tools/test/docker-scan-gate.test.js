// The server image's vulnerability gate (#1864, tools/docker/scan-gate.mjs): fixable Critical
// and High findings in OS packages fail, unless a reviewed, unexpired exception names them;
// everything else is reported. A command-line run shows the exit status CI relies on.
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { evaluate, MAX_EXCEPTION_DAYS, readExceptions, render } from "../docker/scan-gate.mjs";

const TODAY = new Date("2026-12-10T00:00:00Z");
const match = (id, severity, state, name, type = "deb", related = []) => ({
  vulnerability: { id, severity, fix: { state, versions: state === "fixed" ? ["9.9"] : [] } },
  relatedVulnerabilities: related.map((r) => ({ id: r })),
  artifact: { name, version: "1.0", type },
});
const report = (...matches) => ({ matches });
const exceptions = (...entries) => readExceptions({ exceptions: entries }, TODAY);

describe("the gate", () => {
  it("fails on fixable Critical and High findings in OS packages", () => {
    const result = evaluate(
      report(match("CVE-1", "Critical", "fixed", "libc6"), match("CVE-2", "High", "fixed", "openssl")),
      [],
    );
    expect(result.gating.map((f) => f.id)).toEqual(["CVE-1", "CVE-2"]);
  });

  it("reports, never gates, findings without a fix, below High, or outside OS packages", () => {
    const result = evaluate(
      report(
        match("CVE-3", "Critical", "not-fixed", "libc6"),
        match("CVE-4", "Critical", "wont-fix", "libc6"),
        match("CVE-5", "Medium", "fixed", "libc6"),
        match("CVE-6", "Critical", "fixed", "node", "binary"),
        match("GHSA-x", "High", "fixed", "undici", "npm"),
      ),
      [],
    );
    expect(result.gating).toEqual([]);
    expect(result.reported).toHaveLength(5);
  });

  it("gates only Critical with --fail-on critical (the weekly scan)", () => {
    const result = evaluate(
      report(match("CVE-1", "Critical", "fixed", "libc6"), match("CVE-2", "High", "fixed", "openssl")),
      [],
      { failOn: "critical" },
    );
    expect(result.gating.map((f) => f.id)).toEqual(["CVE-1"]);
  });

  it("lets an unexpired exception for the same id and package through, by id or alias", () => {
    const allowed = exceptions(
      { id: "CVE-1", package: "libc6", reason: "not reachable", expires: "2027-01-01" },
      { id: "CVE-9", package: "openssl", reason: "alias", expires: "2027-01-01" },
    );
    const result = evaluate(
      report(match("CVE-1", "High", "fixed", "libc6"), match("DSA-2", "High", "fixed", "openssl", "deb", ["CVE-9"])),
      allowed,
    );
    expect(result.gating).toEqual([]);
    expect(result.excepted.map((f) => f.id)).toEqual(["CVE-1", "DSA-2"]);
  });

  it("does not let an exception for another package through", () => {
    const allowed = exceptions({ id: "CVE-1", package: "libc-bin", reason: "r", expires: "2027-01-01" });
    const result = evaluate(report(match("CVE-1", "High", "fixed", "libc6")), allowed);
    expect(result.gating.map((f) => f.id)).toEqual(["CVE-1"]);
    expect(result.unused.map((e) => e.id)).toEqual(["CVE-1"]);
  });

  it("stops honouring an expired exception, and says it expired", () => {
    const allowed = exceptions({ id: "CVE-1", package: "libc6", reason: "r", expires: "2026-12-09" });
    const result = evaluate(report(match("CVE-1", "Critical", "fixed", "libc6")), allowed);
    expect(result.gating).toHaveLength(1);
    expect(result.gating[0].expired.expires).toBe("2026-12-09");
    expect(render(result)).toContain("Expired exception CVE-1");
  });

  it("refuses exceptions without a reason or expiry, or that expire too far ahead", () => {
    expect(() => exceptions({ id: "CVE-1", package: "libc6", expires: "2027-01-01" })).toThrow(/"reason" is missing/);
    expect(() => exceptions({ id: "CVE-1", package: "libc6", reason: "r" })).toThrow(/"expires" is missing/);
    expect(() => exceptions({ id: "CVE-1", package: "libc6", reason: "r", expires: "soon" })).toThrow(/YYYY-MM-DD/);
    const far = new Date(TODAY.getTime() + (MAX_EXCEPTION_DAYS + 1) * 86_400_000).toISOString().slice(0, 10);
    expect(() => exceptions({ id: "CVE-1", package: "libc6", reason: "r", expires: far })).toThrow(/days ahead/);
    expect(() => readExceptions({}, TODAY)).toThrow(/"exceptions" array/);
  });

  it("lets a pending package update through: that installed version, that fix, up to High", () => {
    const update = exceptions({
      package: "openssl",
      version: "1.0",
      fixedIn: "9.9",
      reason: "fixed by the next base digest",
      expires: "2027-01-01",
    });
    expect(update[0].upTo).toBe("high");
    const later = match("CVE-4", "High", "fixed", "openssl");
    later.vulnerability.fix.versions = ["10.0"];
    const other = match("CVE-5", "High", "fixed", "openssl");
    other.artifact.version = "1.1";
    const result = evaluate(
      report(
        match("CVE-1", "High", "fixed", "openssl"),
        match("CVE-2", "Medium", "fixed", "openssl"),
        match("CVE-3", "Critical", "fixed", "openssl"),
        later,
        other,
        match("CVE-6", "High", "fixed", "libssl3"),
      ),
      update,
    );
    expect(result.excepted.map((f) => f.id)).toEqual(["CVE-1"]);
    expect(result.gating.map((f) => f.id)).toEqual(["CVE-3", "CVE-4", "CVE-5", "CVE-6"]);
    expect(render(evaluate(report(), update))).toContain("Exception openssl 1.0 -> 9.9 matches nothing");
  });

  it("refuses a pending update without its versions, or one that would allow a Critical", () => {
    const base = { package: "openssl", reason: "r", expires: "2027-01-01" };
    expect(() => exceptions({ ...base, version: "1.0" })).toThrow(/"fixedIn" is missing/);
    expect(() => exceptions({ ...base, version: "1.0", fixedIn: "9.9", upTo: "critical" })).toThrow(
      /a Critical always needs its own review/,
    );
    expect(() => exceptions(base)).toThrow(/"id" is missing/);
  });

  it("refuses a file that is not a Grype report", () => {
    expect(() => evaluate({ results: [] }, [])).toThrow(/Grype/);
  });
});

describe("the command", () => {
  const script = resolve(import.meta.dirname, "../docker/scan-gate.mjs");
  const dir = mkdtempSync(join(tmpdir(), "scan-gate-"));
  const run = (matches, extra = []) => {
    writeFileSync(join(dir, "report.json"), JSON.stringify(report(...matches)));
    const summary = join(dir, "summary.md");
    writeFileSync(summary, "");
    const result = spawnSync(
      process.execPath,
      [script, "--report", join(dir, "report.json"), "--summary", summary, "--today", "2026-12-10", ...extra],
      { encoding: "utf8" },
    );
    return { ...result, summary: readFileSync(summary, "utf8") };
  };

  it("exits 1 with an error annotation on a gating finding, 0 otherwise", () => {
    const failing = run([match("CVE-1", "High", "fixed", "openssl")]);
    expect(failing.status).toBe(1);
    expect(failing.stdout).toContain("::error::CVE-1 (high) in openssl");
    expect(failing.summary).toContain("Failing the gate");
    expect(run([match("CVE-1", "Low", "fixed", "openssl")]).status).toBe(0);
  });

  it("checks the shipped exceptions file and exits 2 on a bad one", () => {
    const shipped = resolve(import.meta.dirname, "../../docker/server/vulnerability-exceptions.json");
    expect(run([], ["--exceptions", shipped]).status).toBe(0);
    writeFileSync(join(dir, "bad.json"), JSON.stringify({ exceptions: [{ id: "CVE-1" }] }));
    const bad = run([], ["--exceptions", join(dir, "bad.json")]);
    expect(bad.status).toBe(2);
    expect(bad.stderr).toContain('"package" is missing');
  });
});
