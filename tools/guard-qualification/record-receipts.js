/**
 * Records attested receipts in the support matrix (#1026), for guard-receipts.yml:
 *
 *   node tools/guard-qualification/record-receipts.js <receipt.json>...
 *
 * Each receipt (already copied under tools/guard-qualification/receipts/, its Sigstore bundle
 * beside it) is listed on its agent's row, replacing that row's receipts for the same route,
 * and the row's pin is set to the receipt's agent version, adapter version, host and build,
 * and, from an installed receipt, the digests of the artifacts it ran (`pin.artifacts`). A
 * row's receipts must all share one pin, so receipts of one agent from another build are dropped.
 *
 * A row's scoped claim (`scoped`) on the receipt's route moves with it, in the same edit: its
 * pin becomes the receipt's and its receipts the receipt, so the claim never points at a build
 * or a file the row no longer holds. Only the Orrery build may move a claim: the build and the
 * hook program Orrery built from it. A receipt for another agent version, adapter, host, adapter
 * package or agent runtime than the claim pins is refused here; re-scoping is a reviewed edit.
 * Nothing else in the claim changes, and the checker then judges it against the new receipt.
 *
 * Tiers are not changed here: a promotion is a reviewed edit in the pull request this opens,
 * and the checker refuses it unless the receipts hold it.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { basename, join, relative, resolve } from "node:path";
import { attestedRunId } from "./attestation.js";
import { REPO_ROOT, artifactsOf, driverOf, pinShape, rowReceiptProblems } from "./check-support-matrix.js";

/** `read` reads a receipt the row already lists (repository-relative); injectable for tests. */
export function recordReceipts(
  matrix,
  receipts,
  read = (f) => JSON.parse(readFileSync(join(REPO_ROOT, f), "utf8")),
  runOf = (f) => attestedRunId(REPO_ROOT, f),
) {
  const next = structuredClone(matrix);
  for (const { file, receipt } of receipts) {
    const row = next.agents.find((a) => a.id === receipt.agent);
    if (!row) throw new Error(`${file}: no support-matrix row for agent ${receipt.agent}`);
    // A row and its receipts run on one driver (#1128): an SDK receipt never pins an ACP row.
    if (driverOf(receipt) !== driverOf(row))
      throw new Error(
        `${file}: a receipt on driver ${driverOf(receipt)} cannot pin row ${row.id}, which is on driver ${driverOf(row)}`,
      );
    if (driverOf(row) === "claude-agent-sdk") {
      const wrong = rowReceiptProblems(receipt, row);
      if (wrong.length) throw new Error(`${file}: cannot pin row ${row.id}: ${wrong.join("; ")}`);
    }
    const shape = pinShape(row);
    if (!shape) throw new Error(`${file}: driver ${driverOf(row)} has no pin shape`);
    const pin = {
      ...Object.fromEntries(shape.versions.map((v) => [v, receipt[v]])),
      host: receipt.host,
      build: receipt.build,
    };
    if (!Object.values(pin).every((v) => typeof v === "string" && v !== ""))
      throw new Error(`${file}: names no complete pin`);
    if (receipt.kind === "installed") {
      pin.artifacts = artifactsOf(receipt);
      if (!Object.values(pin.artifacts).every((v) => typeof v === "string" && v !== ""))
        throw new Error(`${file}: names no artifact digests`);
    }
    const samePin = row.pin && JSON.stringify(row.pin) === JSON.stringify(pin);
    const kept = samePin
      ? (row.receipts ?? []).filter((f) => {
          const r = read(f);
          return !(r.route === receipt.route && r.kind === receipt.kind);
        })
      : [];
    const before = row.pin;
    row.pin = pin;
    row.receipts = [...kept.filter((f) => f !== file), file].sort();
    describePin(row, before, file, runOf(file));
    if (row.scoped?.route === receipt.route && receipt.kind === "installed") {
      const moved = claimFollowsBuild(shape)
        .filter(([, of]) => JSON.stringify(of(row.scoped.pin ?? {})) !== JSON.stringify(of(pin)))
        .map(([key]) => key);
      if (moved.length > 0)
        throw new Error(
          `${file}: the scoped claim on ${receipt.route} pins another ${moved.join(", ")}; ` +
            "only a new Orrery build moves a claim, so re-scope it in a reviewed change",
        );
      row.scoped.pin = structuredClone(pin);
      row.scoped.receipts = [file];
    }
  }
  return next;
}

/**
 * Keeps the row's words in step with its new pin (#2281 review): in `tuple` and `unverified`, each
 * old pin value (versions, build) becomes the new one, a named guard-receipts.yml run becomes the
 * run that signed the receipt (read from its Sigstore bundle, `attestedRunId`), and a tuple that
 * said it was not pinned names the receipt. The checker
 * (`pinWordingProblems`) refuses whatever this leaves out of step.
 */
function describePin(row, before, file, runId) {
  const swaps = before
    ? Object.entries(before)
        .filter(([k, v]) => k !== "artifacts" && k !== "host" && typeof v === "string" && v !== row.pin[k])
        .map(([k, v]) => [v, row.pin[k]])
    : [];
  const reword = (text) => {
    let out = text;
    for (const [from, to] of swaps) out = out.split(from).join(to);
    if (runId) out = out.replace(/guard-receipts\.yml run \d+/g, `guard-receipts.yml run ${runId}`);
    return out;
  };
  if (typeof row.tuple === "string") {
    row.tuple = reword(row.tuple);
    if (/not pinned here/.test(row.tuple)) {
      const named = basename(file);
      const run = runId ? ` from guard-receipts.yml run ${runId}` : "";
      row.tuple = row.tuple.replace(
        /not pinned here[^;]*$/,
        `pinned to the signed installed receipt ${named}${run} at build ${row.pin.build}`,
      );
    }
  }
  if (Array.isArray(row.unverified))
    row.unverified = row.unverified.map((u) => (typeof u === "string" ? reword(u) : u));
}

/**
 * What a scoped claim's pin must keep when a receipt moves it: everything but the Orrery build and
 * what Orrery built from it (the hook program, or on the SDK route the bridge's code).
 */
const claimFollowsBuild = (shape) => [
  ...shape.versions.map((v) => [v, (p) => p[v]]),
  ["host", (p) => p.host],
  ...shape.artifacts
    .filter((a) => a !== "hookProgramSha256" && a !== "bridgeSha256")
    .map((a) => [a, (p) => p.artifacts?.[a]]),
];
if (process.argv[1] && resolve(process.argv[1]) === resolve(new URL(import.meta.url).pathname)) {
  const matrixFile = join(REPO_ROOT, "tools/guard-qualification/support-matrix.json");
  const files = process.argv.slice(2).map((f) => relative(REPO_ROOT, resolve(f)));
  const receipts = files.map((file) => ({ file, receipt: JSON.parse(readFileSync(join(REPO_ROOT, file), "utf8")) }));
  const matrix = JSON.parse(readFileSync(matrixFile, "utf8"));
  writeFileSync(matrixFile, `${JSON.stringify(recordReceipts(matrix, receipts), null, 2)}\n`);
}
