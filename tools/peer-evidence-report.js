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
// Given several files it writes one combined report (#2368): the five-agent evidence above, the
// real-model runs (peers-live-1856.test.ts and peers-live-five-1856.test.ts), and the load and
// reconnect checks (`orrery.peer-check.evidence`, packages/testing/src/peers/check-evidence.ts).
// It opens with one row per kind of evidence and is incomplete while a kind is absent, so a report
// never reads as the whole proof when part of it was not given. A real-model file recorded in
// stand-in mode is not real-model evidence, and is refused as such.
//
// Usage:
//   ORRERY_PEER_EVIDENCE=/tmp/peer-evidence.json pnpm exec vitest run packages/testing/test/five-agents-1856.test.ts
//   ORRERY_PEER_EVIDENCE=/tmp/peer-native.json ORRERY_CLAUDE_SDK_CLAUDE=<claude> ORRERY_PEERS_ACP_AGENT=<adapter> \
//     pnpm exec vitest run packages/cli/test/peers-native-1856.test.ts   (and sshd: see peers-native.yml)
//   node tools/peer-evidence-report.js /tmp/peer-evidence.json [--out report.md]
//   node tools/peer-evidence-report.js durable.json native.json peers-live-1856.json peers-live-five-1856.json \
//     load.json reconnect.json [--out report.md]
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

/** Every kind of evidence the combined report wants, in the order it shows them. */
export const COMBINED_PARTS = {
  durable: "Five agents over the journal and the bridge, driven by a script",
  native: "Real daemon and agent programs, scripted stand-in model",
  "live-two": "Two agents with a real model",
  "live-five": "Five agents with a real model, one on a second daemon",
  load: "Limits under concurrent load",
  reconnect: "Two clients through reconnects and a daemon restart",
};
/** Shown when given, never wanted: `durable` runs the same cases over the real journal. */
const OPTIONAL_PARTS = { synthetic: "Five agents in memory, driven by a script" };

const statusOf = (failed) => (failed ? "failed" : "passed");
const isText = (value) => typeof value === "string" && value.trim() !== "";

/** A load or reconnect check: its size, limits and invariants. Its status is judged, never recorded. */
function checkPart(doc) {
  const bad = (what) => {
    throw new Error(`not peer check evidence: ${what}`);
  };
  if (doc.version !== 1) bad("expected version 1");
  if (doc.check !== "load" && doc.check !== "reconnect") bad(`unknown check ${JSON.stringify(doc.check)}`);
  if (!isText(doc.setup)) bad("no setup");
  for (const key of ["size", "limits"])
    if (!doc[key] || typeof doc[key] !== "object" || !Object.values(doc[key]).every(Number.isFinite))
      bad(`${key} must be numbers by name`);
  if (!Array.isArray(doc.invariants) || doc.invariants.length === 0) bad("no invariants");
  for (const i of doc.invariants)
    if (!isText(i?.name) || typeof i.held !== "boolean") bad("an invariant without a name or held");
  const broken = doc.invariants.filter((i) => !i.held);
  const table = (title, values) => [
    `| ${title} | |`,
    "| --- | --- |",
    ...Object.entries(values).map(([name, value]) => `| ${cell(name)} | ${value} |`),
    "",
  ];
  return {
    part: doc.check,
    status: statusOf(broken.length > 0),
    says: broken.length
      ? `${broken.length} of ${doc.invariants.length} invariants broke`
      : `all ${doc.invariants.length} invariants held`,
    body: [
      doc.setup,
      "",
      ...table("Size", doc.size),
      ...table("Limit", doc.limits),
      ...doc.invariants.map(
        (i) => `- ${i.held ? "held" : "**broke**"}: ${i.name}${!i.held && i.detail ? ` (${i.detail})` : ""}`,
      ),
      "",
    ],
  };
}

const TAKEN = new Set(["received", "acknowledged"]);

/** A real-model run, as the live tests record it (`issue: 1856`, `format: 1`). */
function livePart(doc) {
  const bad = (what) => {
    throw new Error(`not real-model evidence: ${what}`);
  };
  if (doc.format !== 1) bad("expected format 1");
  if (doc.case !== undefined && doc.case !== "peers-five") bad(`unknown case ${JSON.stringify(doc.case)}`);
  if (doc.mode !== "live") bad(`recorded in ${JSON.stringify(doc.mode)} mode, with no real model`);
  if (!isText(doc.model)) bad("no model");
  if (!Array.isArray(doc.participants) || !Array.isArray(doc.messages) || !doc.outcome)
    bad("no participants, messages or outcome");
  const five = doc.case === "peers-five";
  const messages = [...doc.messages, ...(five ? (doc.remoteMessages ?? []) : [])];
  if (!messages.every((m) => Array.isArray(m?.deliveries))) bad("a message without its deliveries");
  const deliveries = messages.flatMap((m) => m.deliveries);
  const lost = deliveries.filter((d) => !TAKEN.has(d.state));
  const ended = doc.outcome.passed === true && doc.outcome.runStatus === "succeeded";
  const failed = !ended || deliveries.length === 0 || lost.length > 0;
  const spent = doc.usage?.usdAtOpusRates;
  return {
    part: five ? "live-five" : "live-two",
    status: statusOf(failed),
    says: failed
      ? `run ${doc.outcome.runStatus}, ${lost.length} of ${deliveries.length} deliveries not taken`
      : `${deliveries.length} deliveries, each received or acknowledged`,
    body: [
      `Model: ${cell(doc.model)}. Recorded ${cell(doc.recordedAt)}.${Number.isFinite(spent) ? ` Counted by the proxy at Opus rates: $${spent}.` : ""}`,
      "One run of one conversation: it shows that a real model can use the tools, not how often it does.",
      "",
      "| Participant | Takes messages by | Ended |",
      "| --- | --- | --- |",
      ...doc.participants.map(
        (p) => `| ${cell(p.label)} | ${cell(p.deliveryMode)} | ${cell(p.closeReason ?? p.state)} |`,
      ),
      "",
      ...(five
        ? [
            `Steer to ${cell(doc.steer?.to)}: ${cell(doc.steer?.outcome)}. After the daemon restart, the held message was ${cell(doc.restart?.after?.lateDelivery ?? "not delivered")}.`,
            "",
          ]
        : []),
    ],
  };
}

/** The parts one five-agent file holds: one per level, since a file may mix them. */
function fiveAgentParts(doc) {
  if (doc.version !== 2 || !Array.isArray(doc.runs) || doc.runs.length === 0) renderPeerEvidence(doc);
  if (!doc.runs?.length) throw new Error("not five-agent evidence: no runs");
  return [...new Set(doc.runs.map((run) => run.level))].map((level) => {
    const runs = doc.runs.filter((run) => run.level === level);
    // Rendering checks every run, so a level this report does not know never gets here.
    const report = renderPeerEvidence({ ...doc, runs });
    const passed = runs.filter((run, index) => judgeRun(run, index).status === "passed").length;
    return {
      part: level,
      status: overallStatus(runs),
      says: `${passed} of ${runs.length} run${runs.length === 1 ? "" : "s"} passed all ${REQUIRED_CASES.length} cases`,
      // Its own title goes; its sections sit one level below this report's.
      body: report
        .split("\n")
        .slice(2)
        .map((line) => (line.startsWith("## ") ? `#${line}` : line)),
    };
  });
}

/**
 * One report over several evidence documents, and its status: failed if any part failed, incomplete
 * if one is incomplete or absent, passed otherwise. Throws on a document that is no evidence, and
 * on two of one kind, where one could hide the other.
 * @param {any[]} docs
 */
export function combinePeerEvidence(docs) {
  const parts = docs.flatMap((doc) => {
    if (doc?.kind === "orrery.peer-five-agents.report-input") return fiveAgentParts(doc);
    if (doc?.kind === "orrery.peer-check.evidence") return [checkPart(doc)];
    if (doc?.issue === 1856) return [livePart(doc)];
    throw new Error("not peer collaboration evidence: unknown kind");
  });
  const names = parts.map((p) => p.part);
  const twice = names.filter((name, at) => names.indexOf(name) !== at);
  if (twice.length) throw new Error(`evidence of one kind given more than once: ${[...new Set(twice)].join(", ")}`);
  const wanted = Object.keys(COMBINED_PARTS);
  const absent = wanted.filter((name) => !names.includes(name));
  const status = parts.some((p) => p.status === "failed")
    ? "failed"
    : absent.length || parts.some((p) => p.status === "incomplete")
      ? "incomplete"
      : "passed";
  const titles = { ...OPTIONAL_PARTS, ...COMBINED_PARTS };
  const shown = Object.keys(titles).flatMap((name) => parts.filter((p) => p.part === name));
  const lines = [
    "# Peer collaboration: combined evidence",
    "",
    `Overall: ${STATUS_WORD[status]}.${absent.length ? ` Not given: ${absent.join(", ")}.` : ""}`,
    "Each part shows a different thing, and none stands in for another. The figures state each",
    "test's size. They make no latency promise.",
    "",
    "| Evidence | What ran | Status | Result |",
    "| --- | --- | --- | --- |",
    ...shown.map((p) => `| ${p.part} | ${titles[p.part]} | ${STATUS_WORD[p.status]} | ${cell(p.says)} |`),
    ...absent.map((name) => `| ${name} | ${titles[name]} | *not given* | — |`),
    "",
    ...shown.flatMap((p) => [`## ${titles[p.part]}`, "", ...p.body]),
  ];
  return { status, report: `${lines.join("\n").trimEnd()}\n` };
}

const USAGE = "usage: node tools/peer-evidence-report.js <evidence.json>... [--out report.md]";

function main(argv) {
  const at = argv.indexOf("--out");
  const out = at === -1 ? undefined : argv[at + 1];
  const files = at === -1 ? argv : argv.filter((_, index) => index !== at && index !== at + 1);
  if (files.length === 0 || (at !== -1 && !out) || files.some((file) => file.startsWith("--"))) {
    console.error(USAGE);
    return 2;
  }
  const docs = files.map((file) => JSON.parse(readFileSync(file, "utf8")));
  // Rendering validates every document first; the exit status is the judged results', not the text's.
  const { status, report } =
    docs.length === 1 && docs[0]?.kind === "orrery.peer-five-agents.report-input"
      ? { report: renderPeerEvidence(docs[0]), status: overallStatus(docs[0].runs) }
      : combinePeerEvidence(docs);
  if (out) writeFileSync(out, report);
  else process.stdout.write(report);
  return { passed: 0, failed: 1, incomplete: 3 }[status];
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)
  process.exitCode = main(process.argv.slice(2));
