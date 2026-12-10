#!/usr/bin/env node
/**
 * The vulnerability gate of the server image's CI (#1864): reads Grype's JSON report and the
 * reviewed exceptions file, prints a report, and fails on what the gate does not allow.
 *
 *   node tools/docker/scan-gate.mjs --report grype.json [--fail-on high|critical]
 *     [--exceptions docker/server/vulnerability-exceptions.json] [--summary FILE] [--today YYYY-MM-DD]
 *
 * The gate (#1864's recommended option (a)):
 *   - a finding fails the run when it is in an OS package (deb, rpm, apk), has a fix available
 *     (Grype's fix state "fixed") and is at or above --fail-on (default high: Critical and High);
 *     the weekly scan of the published image passes --fail-on critical;
 *   - unless an exception allows it, with a reason and an expiry date no more than
 *     MAX_EXCEPTION_DAYS ahead. An exception names either a vulnerability id and package, or a
 *     pending package update: `package`, the installed `version` and the `fixedIn` version the
 *     next base-digest bump brings. The second form allows only findings in exactly that
 *     installed version whose fix is exactly `fixedIn`, and only up to High (`upTo`, default and
 *     at most "high"): a Critical, or a finding that needs a later version, still fails. An expired
 *     exception no longer applies, so the finding fails again and someone reviews it; an
 *     exception that matches nothing is reported so it can be removed;
 *   - everything else (no fix yet, lower severities, non-OS packages such as the bundled Node) is
 *     reported, never gating.
 *
 * Exit status: 0 passed, 1 a gating finding, 2 a bad report or exceptions file (or usage).
 */
import { appendFileSync, readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

export const SEVERITIES = ["negligible", "low", "medium", "high", "critical"];
export const OS_TYPES = new Set(["deb", "rpm", "apk"]);
export const MAX_EXCEPTION_DAYS = 90;
const DAY = 86_400_000;

/** The exceptions file's entries, checked. Throws with every problem at once. */
export function readExceptions(json, today) {
  const problems = [];
  const entries = json?.exceptions;
  if (!Array.isArray(entries)) throw new Error('the exceptions file needs an "exceptions" array');
  const latest = today.getTime() + MAX_EXCEPTION_DAYS * DAY;
  const checked = entries.map((entry, index) => {
    const where = `exception ${index + 1}${entry?.id ? ` (${entry.id})` : entry?.package ? ` (${entry.package})` : ""}`;
    const update = entry?.id === undefined && (entry?.version !== undefined || entry?.fixedIn !== undefined);
    for (const key of ["package", "reason", "expires", ...(update ? ["version", "fixedIn"] : ["id"])])
      if (typeof entry?.[key] !== "string" || !entry[key].trim()) problems.push(`${where}: "${key}" is missing`);
    if (update && !["low", "medium", "high"].includes(entry.upTo ?? "high"))
      problems.push(`${where}: "upTo" must be low, medium or high; a Critical always needs its own review`);
    const expires = /^\d{4}-\d{2}-\d{2}$/.test(entry?.expires ?? "") ? new Date(`${entry.expires}T00:00:00Z`) : null;
    if (entry?.expires && (!expires || Number.isNaN(expires.getTime())))
      problems.push(`${where}: "expires" must be a date, YYYY-MM-DD`);
    else if (expires && expires.getTime() > latest)
      problems.push(`${where}: expires ${entry.expires}, more than ${MAX_EXCEPTION_DAYS} days ahead`);
    return {
      ...entry,
      ...(update ? { upTo: entry.upTo ?? "high" } : {}),
      expired: Boolean(expires && expires.getTime() < today.getTime()),
    };
  });
  if (problems.length) throw new Error(problems.join("\n"));
  return checked;
}

/** One line per finding: what the gate needs from Grype's match. */
export function findings(report) {
  if (!Array.isArray(report?.matches)) throw new Error('not a Grype JSON report (no "matches")');
  return report.matches.map((match) => {
    const vulnerability = match.vulnerability ?? {};
    const artifact = match.artifact ?? {};
    return {
      id: vulnerability.id,
      severity: String(vulnerability.severity ?? "unknown").toLowerCase(),
      fixState: vulnerability.fix?.state ?? "unknown",
      fixVersions: vulnerability.fix?.versions ?? [],
      package: artifact.name,
      version: artifact.version,
      type: artifact.type,
      aliases: (match.relatedVulnerabilities ?? []).map((related) => related.id),
    };
  });
}

/** Whether EXCEPTION covers FINDING: by id (or alias) and package, or as a pending package update. */
export function allows(exception, finding) {
  if (exception.package !== finding.package) return false;
  if (exception.id !== undefined) return [finding.id, ...finding.aliases].includes(exception.id);
  return (
    exception.version === finding.version &&
    finding.fixVersions.length === 1 &&
    finding.fixVersions[0] === exception.fixedIn &&
    SEVERITIES.indexOf(finding.severity) <= SEVERITIES.indexOf(exception.upTo)
  );
}

/** How an exception is named in the report. */
const named = (e) => (e.id !== undefined ? `${e.id} (${e.package})` : `${e.package} ${e.version} -> ${e.fixedIn}`);

/** The gate's decision for a report: {gating, excepted, reported, unused}. */
export function evaluate(report, exceptions, { failOn = "high" } = {}) {
  const threshold = SEVERITIES.indexOf(failOn);
  if (threshold < 0) throw new Error(`--fail-on must be one of ${SEVERITIES.join(", ")}`);
  const used = new Set();
  const result = { gating: [], excepted: [], reported: [], unused: [] };
  for (const finding of findings(report)) {
    const gates =
      OS_TYPES.has(finding.type) && finding.fixState === "fixed" && SEVERITIES.indexOf(finding.severity) >= threshold;
    if (!gates) {
      result.reported.push(finding);
      continue;
    }
    const exception = exceptions.find((e) => !e.expired && allows(e, finding));
    if (exception) {
      used.add(exception);
      result.excepted.push({ ...finding, exception });
    } else {
      const expired = exceptions.find((e) => e.expired && allows(e, finding));
      result.gating.push({ ...finding, expired });
    }
  }
  result.unused = exceptions.filter((e) => !used.has(e) && !e.expired);
  result.expired = exceptions.filter((e) => e.expired);
  return result;
}

const row = (f) =>
  `| ${f.id} | ${f.severity} | ${f.package} ${f.version ?? ""} | ${f.type} | ${f.fixVersions.join(", ") || f.fixState} |`;

/** The report as Markdown, for the job summary. */
export function render(result, { title = "Vulnerability scan", failOn = "high" } = {}) {
  const lines = [`### ${title}`, ""];
  const counts = {};
  for (const f of [...result.gating, ...result.excepted, ...result.reported])
    counts[f.severity] = (counts[f.severity] ?? 0) + 1;
  const total = Object.values(counts).reduce((a, b) => a + b, 0);
  lines.push(
    `${total} finding(s): ${
      SEVERITIES.slice()
        .reverse()
        .filter((s) => counts[s])
        .map((s) => `${counts[s]} ${s}`)
        .join(", ") || "none"
    }. The gate fails on fixable ${failOn === "critical" ? "Critical" : "Critical or High"} findings in OS packages.`,
    "",
  );
  const table = (heading, list) => {
    if (!list.length) return;
    lines.push(
      `**${heading}**`,
      "",
      "| Vulnerability | Severity | Package | Type | Fixed in |",
      "| --- | --- | --- | --- | --- |",
    );
    lines.push(...list.map(row), "");
  };
  table("Failing the gate", result.gating);
  table("Allowed by an exception", result.excepted);
  const fixable = result.reported.filter((f) => f.fixState === "fixed" && SEVERITIES.indexOf(f.severity) >= 3);
  table("Reported, fixable High or Critical outside OS packages or below the threshold", fixable);
  for (const e of result.expired) lines.push(`- Expired exception ${named(e)}, ${e.expires}: no longer applies.`);
  for (const e of result.unused) lines.push(`- Exception ${named(e)} matches nothing: remove it.`);
  return `${lines.join("\n").trim()}\n`;
}

function main() {
  const { values } = parseArgs({
    options: {
      report: { type: "string" },
      exceptions: { type: "string" },
      "fail-on": { type: "string", default: "high" },
      summary: { type: "string" },
      title: { type: "string", default: "Vulnerability scan" },
      today: { type: "string" },
    },
  });
  if (!values.report) {
    console.error(
      "usage: node tools/docker/scan-gate.mjs --report grype.json [--fail-on high|critical] [--exceptions FILE] [--summary FILE]",
    );
    process.exit(2);
  }
  const today = new Date(`${values.today ?? new Date().toISOString().slice(0, 10)}T00:00:00Z`);
  let result;
  try {
    const exceptions = values.exceptions
      ? readExceptions(JSON.parse(readFileSync(values.exceptions, "utf8")), today)
      : [];
    result = evaluate(JSON.parse(readFileSync(values.report, "utf8")), exceptions, { failOn: values["fail-on"] });
  } catch (error) {
    console.error(`::error::scan gate: ${error instanceof Error ? error.message : String(error)}`);
    process.exit(2);
  }
  const text = render(result, { title: values.title, failOn: values["fail-on"] });
  process.stdout.write(text);
  if (values.summary) appendFileSync(values.summary, `${text}\n`);
  for (const f of result.gating)
    process.stdout.write(
      `::error::${f.id} (${f.severity}) in ${f.package} ${f.version}, fixed in ${f.fixVersions.join(", ")}${
        f.expired ? `; its exception expired ${f.expired.expires}` : ""
      }: update the base image digest and docker/server/debian-packages.lock, or add a reviewed exception with an expiry\n`,
    );
  for (const e of result.unused) process.stdout.write(`::warning::exception ${named(e)} matches nothing; remove it\n`);
  process.exit(result.gating.length ? 1 : 0);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main();
