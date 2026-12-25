/**
 * Records a staged directory's receipts (stage-receipts.js) in the support matrix (#1026), for
 * guard-receipts.yml:
 *
 *   node tools/guard-qualification/record-receipts.js <signed-dir>
 *   node tools/guard-qualification/record-receipts.js --rehearse [--before-signing] <staged-dir>
 *
 * The first is what the proposal job commits. The second makes the same edit from receipts nobody
 * signed (#1073), so that a recording defect fails before a signature exists: `rehearse` below.
 * Both write to this checkout, so rehearse only in one that is thrown away.
 *
 * Each receipt is copied under tools/guard-qualification/receipts/ with its Sigstore bundle
 * beside it, and is listed on its agent's row, replacing that row's receipts for the same route,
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
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { attestedRunId, bundlePathFor } from "./attestation.js";
import {
  REPO_ROOT,
  artifactsOf,
  checkSupportMatrix,
  driverOf,
  loadAssertions,
  loadCatalogue,
  pinShape,
  rowReceiptProblems,
} from "./check-support-matrix.js";

const RECEIPTS = "tools/guard-qualification/receipts";
const MATRIX = "tools/guard-qualification/support-matrix.json";

/**
 * `read` reads a receipt the row already lists (repository-relative); injectable for tests.
 * `outOfScope` is told why a scoped claim may not follow its receipt, and throws unless the
 * caller (a rehearsal) only wants to know.
 */
export function recordReceipts(
  matrix,
  receipts,
  read = (f) => JSON.parse(readFileSync(join(REPO_ROOT, f), "utf8")),
  runOf = (f) => attestedRunId(REPO_ROOT, f),
  outOfScope = (why) => {
    throw new Error(why);
  },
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
        outOfScope(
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

/**
 * Record the receipts staged in `dir` in the checkout at `root`: copy each with its bundle, move
 * the matrix's pins, drop the receipts nothing lists any more, and format the matrix as the
 * repository's format check expects. Returns the files written, repository-relative. Throws when
 * one of them would fail that check. `outOfScope` is `recordReceipts`'s.
 */
export async function recordStaged(dir, root = REPO_ROOT, outOfScope = undefined) {
  const read = (f) => JSON.parse(readFileSync(join(root, f), "utf8"));
  const { receipts: staged } = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  mkdirSync(join(root, RECEIPTS), { recursive: true });
  const receipts = staged.map(({ name }) => {
    const file = `${RECEIPTS}/${name}`;
    for (const f of [name, bundlePathFor(name)]) copyFileSync(join(dir, f), join(root, RECEIPTS, f));
    return { file, receipt: read(file) };
  });
  const matrix = recordReceipts(read(MATRIX), receipts, read, (f) => attestedRunId(root, f), outOfScope);

  const listed = new Set(matrix.agents.flatMap((a) => [...(a.receipts ?? []), ...(a.scoped?.receipts ?? [])]));
  for (const f of readdirSync(join(root, RECEIPTS))) {
    const file = `${RECEIPTS}/${f}`;
    if (!listed.has(file.replace(/\.sigstore\.json$/, ""))) rmSync(join(root, file));
  }

  // The receipts are signed bytes and stay as signed (.prettierignore); only the matrix is formatted.
  const prettier = await import("prettier");
  const optionsFor = async (file) => ({
    ...(await prettier.resolveConfig(join(root, file), { useCache: false })),
    filepath: join(root, file),
  });
  const text = JSON.stringify(matrix, null, 2);
  writeFileSync(join(root, MATRIX), await prettier.format(text, await optionsFor(MATRIX)));
  const written = [MATRIX, ...[...listed].flatMap((f) => [f, bundlePathFor(f)])].filter((f) =>
    existsSync(join(root, f)),
  );
  const unformatted = [];
  for (const file of written) {
    const { ignored } = await prettier.getFileInfo(join(root, file), { ignorePath: join(root, ".prettierignore") });
    if (!ignored && !(await prettier.check(readFileSync(join(root, file), "utf8"), await optionsFor(file))))
      unformatted.push(file);
  }
  if (unformatted.length) throw new Error(`would fail the format check: ${unformatted.join(", ")}`);
  return written;
}

/**
 * Record receipts nobody signed, as the proposal would record them signed (#1073). Each gets a
 * stand-in bundle that names `runId` where a signing certificate does and holds no signature, so
 * `gh attestation verify` refuses it. Everything but the attestation is then checked.
 *
 * `outOfScope` lists the scoped claims that pin another agent, adapter or runtime than this run's.
 * The proposal refuses those, because only a reviewed edit may re-scope a claim. A pull request
 * that moves an agent's version cannot make that edit yet (there is no receipt to point it at),
 * so the rehearsal moves the claim, checks the rest, and leaves the caller to decide.
 */
export async function rehearse(dir, runId, root = REPO_ROOT) {
  const { receipts } = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
  const rawBytes = Buffer.from(`unsigned rehearsal: actions/runs/${runId}`).toString("base64");
  for (const { name } of receipts)
    writeFileSync(
      join(dir, bundlePathFor(name)),
      `${JSON.stringify({ verificationMaterial: { certificate: { rawBytes } } })}\n`,
    );
  const outOfScope = [];
  await recordStaged(dir, root, (why) => outOfScope.push(why));
  const read = (f) => JSON.parse(readFileSync(join(root, f), "utf8"));
  const problems = checkSupportMatrix(
    read(MATRIX),
    loadCatalogue(),
    (f) => existsSync(join(root, f)),
    read,
    loadAssertions(),
    () => [],
    undefined,
    undefined,
    (f) => attestedRunId(root, f),
  );
  return { problems, outOfScope };
}

if (process.argv[1] && resolve(process.argv[1]) === resolve(new URL(import.meta.url).pathname)) {
  const args = process.argv.slice(2);
  const flags = args.filter((a) => a.startsWith("--"));
  const [dir, ...rest] = args.filter((a) => !a.startsWith("--"));
  const unknown = flags.some((f) => f !== "--rehearse" && f !== "--before-signing");
  if (!dir || rest.length || unknown || (flags.includes("--before-signing") && !flags.includes("--rehearse"))) {
    console.error("usage: record-receipts.js <signed-dir> | --rehearse [--before-signing] <staged-dir>");
    process.exit(2);
  }
  if (!flags.includes("--rehearse")) {
    for (const f of await recordStaged(dir)) console.log(`recorded ${f}`);
  } else {
    const { problems, outOfScope } = await rehearse(dir, process.env["GITHUB_RUN_ID"] ?? "0");
    // A run about to sign must not go on to a signature its proposal would refuse.
    const refused = flags.includes("--before-signing") ? outOfScope : [];
    if (!refused.length) for (const w of outOfScope) console.log(`::warning title=A signed run would be refused::${w}`);
    for (const p of [...problems, ...refused]) console.error(p);
    if (problems.length + refused.length) process.exit(1);
    console.log("the receipts record cleanly");
  }
}
