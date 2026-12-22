// Renders the five-agent proof's evidence (#1856, written by `writeFiveAgentEvidence` in
// packages/testing/src/five-agents.ts) as the markdown report the operator guide links to
// (docs/peer-collaboration.md, "Evidence"). It says first what the evidence is (its level:
// `synthetic`, a driver against a PeerService; `durable`, the same driver over the journal and the
// delegation bridge; `native`, a real daemon and real agent processes against a scripted stand-in
// model, written by packages/cli/test/peers-native-1856.test.ts, with the route it ran on), then one
// row per run with its status, one row per required case with how many
// runs passed, failed or skipped it and why, where each delivery ended, and every invariant that
// did not hold. A run that skipped a required case is `incomplete`, never passed. The figures are
// the test's size; the report makes no latency promise, and says so.
//
// Usage:
//   ORRERY_PEER_EVIDENCE=/tmp/peer-evidence.json pnpm exec vitest run packages/testing/test/five-agents-1856.test.ts
//   ORRERY_PEER_EVIDENCE=/tmp/peer-native.json ORRERY_CLAUDE_SDK_CLAUDE=<claude> ORRERY_PEERS_ACP_AGENT=<adapter> \
//     pnpm exec vitest run packages/cli/test/peers-native-1856.test.ts   (and sshd: see peers-native.yml)
//   node tools/peer-evidence-report.js /tmp/peer-evidence.json [--out report.md]
// Exit status: 0 every run passed, 1 a run failed, 3 none failed but a run is incomplete, 2 usage.
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const STATES = ["pending", "claimed", "received", "acknowledged", "expired", "cancelled", "undeliverable", "failed"];

/** What each level of evidence is, in the report's words. */
const LEVELS = {
  synthetic:
    "Fixture evidence: a driver calls a PeerService directly, with no agent processes, daemon transport or tunnel. It checks the mailbox's contract under the faults. It is not a native five-agent qualification of an installed Orrery.",
  durable:
    "Durable evidence: the same driver against the journal-backed PeerService over a JSONL mailbox journal, rebuilt from that file for the restart case, with the delegate served across the delegation bridge from a second service whose tunnel is dropped and restored. No agent processes or daemon transport: it is not a native five-agent qualification of an installed Orrery either.",
  native:
    "Native evidence: a real `orrery serve` with the flag on runs a workflow whose collaborating steps are real agent processes, each making its own peer tool calls through the daemon, with checkpoint delivery, an operator's steer into a running turn, an operator's cancel and a daemon restart over the journal. A scripted stand-in answers for the model, so it shows what Orrery and the agent program do, not how a real model uses the tools. A case it cannot drive is skipped with why.",
};

/** A native run's route: which agent program, on which driver, against what instead of a model. */
function checkRoute(run, bad) {
  const route = run.route;
  if (run.level !== "native") {
    if (route !== undefined) bad("a route is recorded only for native evidence");
    return;
  }
  if (!route || typeof route !== "object") bad("native evidence without its route");
  for (const key of ["driver", "agent", "model"])
    if (typeof route[key] !== "string" || !route[key].trim()) bad(`native evidence whose route has no ${key}`);
}

/** Every case the proof requires (`FIVE_AGENT_FAULTS`); a run without one of them is incomplete. */
export const REQUIRED_CASES = [
  "replay-send",
  "kill-sender-after-admission",
  "kill-recipient-at-claim",
  "replace-session-with-shim",
  "revoke-mid-delivery",
  "expire",
  "cancel-during-delivery",
  "fill-mailbox",
  "steer",
  "restart-daemon",
  "drop-tunnel",
];

const RESULTS = new Set(["passed", "failed", "skipped"]);
const STATUSES = new Set(["passed", "failed", "incomplete"]);

/**
 * One run's status from its structured results, never from its own `status` field alone: failed if
 * an invariant broke or a case failed, incomplete if a required case was skipped or is absent,
 * passed otherwise. Throws on a run whose shape is not evidence: a case row twice, a recorded
 * status that disagrees with its results in either direction (a recorded failure is never read
 * as a pass), or a recorded `missing` that names other cases than its rows leave unrun.
 */
export function judgeRun(run, index = 0) {
  const where = `run ${index} (seed ${run?.seed})`;
  const bad = (what) => {
    throw new Error(`not five-agent evidence: ${where}: ${what}`);
  };
  if (!run || typeof run !== "object") bad("not an object");
  if (!(run.level in LEVELS)) bad(`unknown level ${JSON.stringify(run.level)}`);
  if (!STATUSES.has(run.status)) bad(`unknown status ${JSON.stringify(run.status)}`);
  checkRoute(run, bad);
  if (!Array.isArray(run.faults) || !Array.isArray(run.invariants) || !Array.isArray(run.missing))
    bad("faults, invariants and missing must be lists");
  for (const f of run.faults)
    if (!REQUIRED_CASES.includes(f?.fault) || !RESULTS.has(f.result) || typeof f.outcome !== "string")
      bad(`a case with an unknown name or result: ${JSON.stringify(f?.fault)} ${JSON.stringify(f?.result)}`);
  const rows = run.faults.map((f) => f.fault);
  const twice = rows.filter((name, at) => rows.indexOf(name) !== at);
  if (twice.length) bad(`a case recorded more than once: ${[...new Set(twice)].join(", ")}`);
  for (const i of run.invariants)
    if (typeof i?.name !== "string" || typeof i.held !== "boolean") bad("an invariant without a name or held");
  const absent = REQUIRED_CASES.filter((name) => !run.faults.some((f) => f.fault === name));
  const skipped = run.faults.filter((f) => f.result === "skipped").map((f) => f.fault);
  const missing = [...skipped, ...absent];
  const failed = run.invariants.some((i) => !i.held) || run.faults.some((f) => f.result === "failed");
  const status = failed ? "failed" : missing.length ? "incomplete" : "passed";
  if (run.status !== status) bad(`recorded as ${run.status}, but its results are ${status}`);
  const recorded = [...run.missing].sort();
  if (recorded.length !== missing.length || [...missing].sort().some((name, at) => recorded[at] !== name))
    bad(`recorded as missing ${JSON.stringify(run.missing)}, but its case rows leave ${JSON.stringify(missing)} unrun`);
  return { status, missing };
}

/** A table cell: never a raw pipe or line break, which would split the row. */
const cell = (value) => String(value).replaceAll("|", "\\|").replaceAll("\n", " ");

const STATUS_WORD = { passed: "passed", failed: "**failed**", incomplete: "*incomplete*" };

/** The worst judged status across runs: failed, then incomplete, then passed. No runs is incomplete. */
export function overallStatus(runs) {
  const judged = runs.map((run, index) => judgeRun(run, index).status);
  if (judged.includes("failed")) return "failed";
  if (!judged.length || judged.includes("incomplete")) return "incomplete";
  return "passed";
}

/**
 * The report, as markdown. Throws on a document that is not version 2 five-agent evidence, so a
 * wrong or older file is a loud failure rather than a report that reads as a pass.
 * @param {{ kind: string; version: number; note?: string; runs: any[] }} doc
 */
export function renderPeerEvidence(doc) {
  if (doc?.kind !== "orrery.peer-five-agents.report-input" || doc.version !== 2 || !Array.isArray(doc.runs))
    throw new Error("not five-agent evidence: expected kind orrery.peer-five-agents.report-input, version 2");
  const runs = doc.runs;
  const judged = runs.map((run, index) => judgeRun(run, index));
  const count = (status) => judged.filter((j) => j.status === status).length;
  const levels = [...new Set(runs.map((run) => run.level))].sort();
  const faults = REQUIRED_CASES;
  const lines = [
    "# Peer collaboration: five-agent evidence",
    "",
    ...levels.map((level) => `**Level: ${level}.** ${LEVELS[level] ?? "A level this report does not know."}`),
    "",
    ...[...new Set(runs.filter((run) => run.route).map((run) => JSON.stringify(run.route)))].map((text) => {
      const route = JSON.parse(text);
      return `Route: ${cell(route.agent)} on the \`${cell(route.driver)}\` driver; the model was ${cell(route.model)}.`;
    }),
    ...(runs.some((run) => run.route) ? [""] : []),
    `Overall: ${STATUS_WORD[overallStatus(runs)]}. ${runs.length} ${runs.length && runs.every((run) => run.level === "native") ? "run" : "seeded run"}${runs.length === 1 ? "" : "s"}: ${count("passed")} passed, ${count("incomplete")} incomplete, ${count("failed")} failed.`,
    "A run is incomplete when it skipped a required case; a skipped case is never a pass.",
    "These figures state the test's size. They make no latency promise.",
    "",
    "## Runs",
    "",
    "| Seed | Level | Status | Messages | Deliveries | Cases passed | Missing |",
    "| --- | --- | --- | --- | --- | --- | --- |",
    ...runs.map((run, index) => {
      const { status, missing } = judged[index];
      const passed = run.faults.filter((f) => f.result === "passed").length;
      return `| ${run.seed} | ${cell(run.level)} | ${STATUS_WORD[status]} | ${run.size.messages} | ${run.size.deliveries} | ${passed} of ${REQUIRED_CASES.length} | ${cell(missing.join(", ") || "none")} |`;
    }),
    "",
    "## Required cases",
    "",
    "How many runs passed, failed and skipped each case, and why the skipped ones were not run. A case",
    "a run does not mention at all counts as skipped.",
    "",
    "| Case | Passed | Failed | Skipped | Skipped, because |",
    "| --- | --- | --- | --- | --- |",
    ...faults.map((fault) => {
      const records = runs.map((run) => run.faults.find((f) => f.fault === fault));
      const of = (result) => records.filter((r) => r?.result === result).length;
      const reasons = [
        ...new Set(
          records
            .filter((r) => r === undefined || r.result === "skipped")
            .map((r) => r?.outcome ?? "not in the evidence"),
        ),
      ];
      const skipped = records.filter((r) => r === undefined || r.result === "skipped").length;
      return `| ${fault} | ${of("passed")} | ${of("failed")} | ${skipped} | ${cell(reasons.join("; ") || "—")} |`;
    }),
    "",
    "## Where deliveries ended",
    "",
    `| Seed | ${STATES.join(" | ")} |`,
    `| --- | ${STATES.map(() => "---").join(" | ")} |`,
    ...runs.map((run) => `| ${run.seed} | ${STATES.map((state) => run.states[state] ?? 0).join(" | ")} |`),
    "",
    "## Invariants",
    "",
  ];
  const broken = runs.flatMap((run) =>
    run.invariants
      .filter((i) => !i.held)
      .map((i) => `- seed ${run.seed}: ${i.name}${i.detail ? ` (${i.detail})` : ""}`),
  );
  const names = [...new Set(runs.flatMap((run) => run.invariants.map((i) => i.name)))];
  if (broken.length) lines.push("Did not hold:", "", ...broken, "");
  else lines.push(`All ${names.length} invariants held in every run that checked them:`, "");
  lines.push(...names.map((name) => `- ${name}`), "");
  return lines.join("\n");
}

function main(argv) {
  const [file, ...rest] = argv;
  if (!file) {
    console.error("usage: node tools/peer-evidence-report.js <evidence.json> [--out report.md]");
    return 2;
  }
  const out = rest[0] === "--out" ? rest[1] : undefined;
  const doc = JSON.parse(readFileSync(file, "utf8"));
  // Rendering validates every run first; the exit status is the judged results', not the text's.
  const report = renderPeerEvidence(doc);
  if (out) writeFileSync(out, report);
  else process.stdout.write(report);
  return { passed: 0, failed: 1, incomplete: 3 }[overallStatus(doc.runs)];
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)
  process.exitCode = main(process.argv.slice(2));
