/**
 * Reads the receipt of an evals acceptance run (evals-live-receipt.ts, #2477) for evals-acceptance.yml.
 *
 *   node tools/evals-receipt.mjs check <dir>            exits 1 unless the evidence is there, complete and accepted,
 *                                                       and the proxy ended with no refusal, breach or open call
 *   node tools/evals-receipt.mjs summary <dir> <title>  prints what it holds as Markdown, whatever state it is in
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";

const [mode, dir, title = "Evals acceptance"] = process.argv.slice(2);
if ((mode !== "check" && mode !== "summary") || !dir) {
  console.error("usage: evals-receipt.mjs check|summary <dir> [title]");
  process.exit(2);
}

const text = (name) => {
  try {
    return readFileSync(join(dir, name), "utf8");
  } catch {
    return undefined;
  }
};

function read() {
  const raw = text("evidence.json");
  if (raw === undefined) return { why: "there is no receipt" };
  try {
    const receipt = JSON.parse(raw);
    if (typeof receipt?.status === "string") return { receipt };
  } catch {
    // Said below.
  }
  return { why: "the receipt cannot be read" };
}

const { receipt, why } = read();
const problems = Array.isArray(receipt?.problems) ? receipt.problems.map(String) : [];
// Checked here too, against what the proxy held at the end, and not taken from `accepted` alone.
const { usage, inFlightUsd: open } = receipt?.spend ?? {};
const none = (list) => Array.isArray(list) && list.length === 0;
const settled = none(usage?.refusals) && none(usage?.breaches) && open === 0;
const isText = (v) => typeof v === "string" && v !== "";
/** The finished experiment is there: its report, what it was pinned to, and every planned trial. */
function recorded({ report, pins, trials } = {}) {
  return (
    report?.complete === true &&
    isText(pins?.suiteRevision) &&
    Object.keys(pins.workflows ?? {}).length > 0 &&
    Array.isArray(trials) &&
    trials.length > 0 &&
    trials.length === report.counts?.planned &&
    trials.every(
      (t) =>
        isText(t?.trialId) &&
        isText(t.status) &&
        Array.isArray(t.grades) &&
        (t.status !== "finished" || t.grades.length > 0),
    )
  );
}
/** What is missing from a receipt, or contradicts what it claims. */
const gaps = receipt
  ? [
      ...(Array.isArray(receipt.problems) ? [] : ["its list of problems is missing"]),
      ...(settled ? [] : ["the proxy's final account has a refusal, a breach or an open call, or is missing"]),
      ...(recorded(receipt.experiment ?? {})
        ? []
        : ["its experiment is incomplete or missing: the report, pins or trials"]),
    ]
  : [];
const qualifies = receipt?.status === "complete" && receipt.accepted === true && none(problems) && none(gaps);

if (mode === "check") {
  if (qualifies) process.stdout.write("the receipt is complete and accepted\n");
  else {
    console.error(
      `this run does not count as evidence: ${why ?? `the receipt says status ${receipt.status}, accepted ${receipt.accepted}`}`,
    );
    for (const problem of [...gaps, ...problems]) console.error(`- ${problem}`);
    process.exitCode = 1;
  }
} else {
  const plain = (s) => s.replace(/[<>`|[\]\r\n]/g, " ");
  const usd = (n) => (typeof n === "number" ? `$${n.toFixed(4)}` : "an unknown amount");
  const out = [`### ${title}`, ""];
  if (!receipt) out.push(`**Not accepted: ${why}.** What this run spent is unknown.`);
  else {
    const { estimatedUsd, inFlightUsd } = receipt.spend ?? {};
    const counted = `${usd(estimatedUsd)} for finished calls and ${usd(inFlightUsd)} reserved for calls with no answer`;
    out.push(qualifies ? "Accepted." : `**Not accepted.** The receipt's status is ${plain(receipt.status)}.`, "");
    if (receipt.status === "running")
      out.push(
        `The run ended before its receipt was finished. This is the last snapshot, from ${plain(String(receipt.updatedAt))}.`,
        `**What the run spent is uncertain:** the proxy had counted ${counted} by then, and calls made later are not in it.`,
      );
    else out.push(`The proxy counted ${counted}.`);
    out.push("These are the proxy's estimates at Opus 5.5 list prices, not the provider's bill.", "");
    for (const problem of [...gaps, ...problems]) out.push(`- ${plain(problem)}`);
    for (const name of ["usage.txt", "report.md"]) out.push("", text(name) ?? "");
  }
  process.stdout.write(`${out.join("\n")}\n`);
}
