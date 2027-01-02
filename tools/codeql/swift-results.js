// The Swift results a full scan on main leaves for pull requests to reuse, and the rules for
// reusing them (`.github/workflows/codeql.yml`). A scan is skipped only on evidence, never on a name:
//
//   - the artifact comes from a completed, successful run of that workflow, in this repository, for
//     a commit on main, started by a push, the schedule or a dispatch, never by a pull request;
//   - it was made from the same inputs (tools/codeql/swift-inputs.js), by the same CodeQL and Swift
//     query pack this run would use;
//   - it is at most MAX_AGE_DAYS old, so what the digest cannot see (the runner image, Xcode) and
//     new queries reach unchanged code within a week. The newest run is considered first, so each
//     scan of the same inputs supersedes the one before.
//
// Anything missing, unreadable or different means "scan". The reason is printed either way. The
// decision names the artifact by id and its SARIF by hash, and the job that reports the results
// downloads that artifact and checks it again: a download that is not what was chosen fails the job.
//
//   node tools/codeql/swift-results.js record <dir> <digest> <codeql>   on main, beside the SARIF
//   node tools/codeql/swift-results.js find <digest> <codeql>           on a pull request
//   node tools/codeql/swift-results.js fetch <dir> <digest> <selected>  before reporting them
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

export const MAX_AGE_DAYS = 7;
export const WORKFLOW = ".github/workflows/codeql.yml";
export const SARIF = "swift.sarif";
export const EVIDENCE = "evidence.json";
const TRUSTED_EVENTS = ["push", "schedule", "workflow_dispatch"];
const DAY_MS = 24 * 60 * 60 * 1000;

export const artifactName = (digest) => `codeql-swift-${digest}`;
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

/** The CodeQL a scan runs with: its version and that of the Swift queries bundled with it. */
export function analyzer(codeql, run = execFileSync) {
  const json = (...args) => JSON.parse(run(codeql, [...args, "--format=json"], { encoding: "utf8" }));
  const { version } = json("version");
  const [pack] = json("resolve", "qlpacks")["codeql/swift-queries"] ?? [];
  const queries = pack && /[\\/](\d+\.\d+\.\d+[^\\/]*)[\\/]?$/.exec(pack)?.[1];
  if (!version || !queries) throw new Error("this CodeQL does not say its version or its Swift queries'");
  return { codeql: version, queries };
}

/** What a scan on main writes beside its SARIF. Throws unless the SARIF is a CodeQL result. */
export function record({ sarif, digest, using, env, xcode }) {
  const driver = JSON.parse(sarif).runs?.[0]?.tool?.driver;
  if (driver?.name !== "CodeQL") throw new Error("not a CodeQL result");
  return {
    schema: 1,
    digest,
    sarif: sha256(sarif),
    analyzer: using,
    commit: env.GITHUB_SHA,
    run: Number(env.GITHUB_RUN_ID),
    // Not compared: a pull request cannot know them without a Mac. MAX_AGE_DAYS bounds their drift.
    image: `${env.ImageOS ?? "unknown"} ${env.ImageVersion ?? "unknown"}`,
    xcode,
  };
}

/** Why `run` may not vouch for its artifact, or undefined when it may. */
export function runRefusal(run, now) {
  if (run.path?.split("@")[0] !== WORKFLOW) return "it is not a run of the CodeQL workflow";
  if (run.head_branch !== "main" || !TRUSTED_EVENTS.includes(run.event)) return "it is not a run of main";
  if (!run.repository?.id || run.head_repository?.id !== run.repository.id) return "it ran another repository's code";
  if (run.status !== "completed" || run.conclusion !== "success") return "it has not succeeded";
  const age = now - Date.parse(run.created_at);
  if (!(age >= 0 && age <= MAX_AGE_DAYS * DAY_MS)) return `it is not from the last ${MAX_AGE_DAYS} days`;
  return undefined;
}

/** Why these files may not stand in for a scan, or undefined when they may. */
export function evidenceRefusal({ evidence, sarif }, { digest, using, run }) {
  if (evidence.schema !== 1 || evidence.run !== run.id || evidence.commit !== run.head_sha)
    return "its evidence is not its own";
  if (evidence.digest !== digest) return "it read other inputs";
  if (evidence.sarif !== sha256(sarif)) return "its results are not the ones it recorded";
  if (evidence.analyzer?.codeql !== using.codeql || evidence.analyzer?.queries !== using.queries)
    return "it used another CodeQL or other queries";
  return undefined;
}

/**
 * The newest run on main whose results stand for `digest`. `source` lists the artifacts, reads a run
 * and downloads one artifact's two files; whatever it throws refuses that candidate only.
 */
export function find({ digest, using, source, now = Date.now() }) {
  const refused = [];
  const listed = source.artifacts(artifactName(digest));
  const candidates = listed
    .filter((artifact) => artifact.name === artifactName(digest) && !artifact.expired)
    .sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
  for (const artifact of candidates) {
    const id = artifact.workflow_run?.id;
    try {
      const run = source.run(id);
      let why = runRefusal(run, now);
      if (!why) {
        const files = source.files(artifact.id);
        why = evidenceRefusal(files, { digest, using, run });
        if (!why)
          return {
            selected: { artifact: artifact.id, run: run.id, commit: run.head_sha, sarif: sha256(files.sarif), using },
            refused,
          };
      }
      refused.push(`run ${id}: ${why}`);
    } catch {
      refused.push(`run ${id}: its evidence could not be read`);
    }
  }
  return { refused };
}

/** The SARIF of the artifact `selected` names. Throws unless it is exactly what the decision chose. */
export function fetchSelected({ selected, digest, source }) {
  const { artifact, run, commit, sarif, using } = selected;
  if (![artifact, run, commit, sarif, using?.codeql, using?.queries].every(Boolean))
    throw new Error("the decision does not name what it chose");
  const files = source.files(artifact);
  const why =
    evidenceRefusal(files, { digest, using, run: { id: run, head_sha: commit } }) ??
    (sha256(files.sarif) === sarif ? undefined : "its results are not the ones chosen");
  if (why) throw new Error(`artifact ${artifact}: ${why}`);
  return files.sarif;
}

/** GitHub, through `gh` with the job's own token. */
function github(repository) {
  const gh = (path) =>
    execFileSync("gh", ["api", `repos/${repository}/actions/${path}`], {
      maxBuffer: 64 * 1024 * 1024,
      timeout: 60_000,
    });
  return {
    artifacts: (name) => JSON.parse(gh(`artifacts?per_page=100&name=${encodeURIComponent(name)}`)).artifacts,
    run: (id) => JSON.parse(gh(`runs/${id}`)),
    files: (id) => {
      const dir = mkdtempSync(join(tmpdir(), "orrery-codeql-swift-"));
      try {
        const zip = join(dir, "artifact.zip");
        writeFileSync(zip, gh(`artifacts/${id}/zip`));
        const file = (name) => execFileSync("unzip", ["-p", zip, name], { maxBuffer: 64 * 1024 * 1024 });
        return { evidence: JSON.parse(file(EVIDENCE)), sarif: file(SARIF) };
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    },
  };
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const [command, ...args] = process.argv.slice(2);
  if (command === "record" && args.length === 3) {
    const [dir, digest, codeql] = args;
    const xcode = execFileSync("xcodebuild", ["-version"], { encoding: "utf8" }).trim().split("\n").join(", ");
    const sarif = readFileSync(join(dir, SARIF));
    const evidence = record({ sarif, digest, using: analyzer(codeql), env: process.env, xcode });
    writeFileSync(join(dir, EVIDENCE), `${JSON.stringify(evidence, null, 2)}\n`);
  } else if (command === "find" && args.length === 2) {
    const [digest, codeql] = args;
    const using = analyzer(codeql);
    const { selected, refused } = find({ digest, using, source: github(process.env.GITHUB_REPOSITORY) });
    for (const line of refused) console.error(line);
    const policy = `CodeQL ${using.codeql}, Swift queries ${using.queries}, at most ${MAX_AGE_DAYS} days old`;
    if (selected) {
      process.stdout.write(`selected=${JSON.stringify(selected)}\n`);
      process.stdout.write(`reason=reused main's results from run ${selected.run} at ${selected.commit} (${policy})\n`);
    } else {
      const why = refused.length ? refused[0] : "none saved";
      process.stdout.write(`reason=scanned: main has no results to reuse for these inputs (${why}; ${policy})\n`);
    }
  } else if (command === "fetch" && args.length === 3) {
    const [dir, digest, chosen] = args;
    const source = github(process.env.GITHUB_REPOSITORY);
    const sarif = fetchSelected({ selected: JSON.parse(chosen), digest, source });
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, SARIF), sarif);
  } else {
    console.error("usage: swift-results.js record <dir> <digest> <codeql> | find <digest> <codeql>");
    console.error("       swift-results.js fetch <dir> <digest> <selected>");
    process.exit(2);
  }
}
