#!/usr/bin/env node
/**
 * The server image's floating tags (#1866): `latest` and `X.Y` follow the update feed's server
 * `stable` ring, `preview` its `preview` ring. Desktop feed (promote) dispatches Release (image
 * tags) when it takes the server channel's ring to 100%; a rollout below 100% or a halt moves
 * nothing. A floating tag never moves to an older version, and the `internal` ring has none
 * (pin a version instead).
 *
 * The dispatch is only a hint. Immediately before each registry write the feed's live
 * rings.json is read again (tools/deploy/feed-r2.sh read-rings, a read-only key), and the
 * write happens only while the server ring still offers exactly this version to everyone and
 * the servers are not stopped (ringAllows). That check sits at the write boundary itself:
 * Registry.tag runs it after its preparatory reads (the target and the tag's current manifest),
 * immediately before the mutating PUT, and again before any resend of that PUT (a redirect or a
 * retry with a fresh token). A ring that has moved on, a rollout that never reached 100%, or a
 * stop switch set after the dispatch moves nothing from then on. The forward-only rule (decide)
 * still applies on top: it orders tags, it does not authorize them.
 *
 * Limit: a just-in-time check is not a transaction across the feed and the registry. The feed
 * offers no lock or compare-and-swap that a registry write could be bound to, so a ring change
 * that lands after the last read of rings.json and before the registry applies the PUT (one
 * request's round trip) is not seen by this run. The window is that one request, never a whole
 * run; a tag written in it stays until the ring's next promotion moves it forward (tags never
 * move back), so consumers that need an exact image pin X.Y.Z or the recorded digest.
 *
 *   node tools/docker/floating-tags.mjs move --image REPO --ring stable|preview --version X.Y.Z[-rc.N]
 *     --digest sha256:INDEX [--dry-run]
 *
 * prints one line per tag: `TAG: moved from VERSION`, `TAG: set`, `TAG: already VERSION` or the
 * refusal, and exits 1 when any tag was refused (the others still move). The version a tag
 * names now is read from its index's org.opencontainers.image.version annotation. The CLI
 * always checks the live ring state (the feed's FEED_* and AWS_* variables); there is no flag
 * to skip it, a dry run included.
 */
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { validateRings } from "../deploy/feed-worker/rings.js";
import { Registry } from "./registry.mjs";

const VERSION = /^(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$/;
const VERSION_ANNOTATION = "org.opencontainers.image.version";

/** Compare two versions: negative when A is older. A final is newer than its candidates. */
export function compareVersions(a, b) {
  const [pa, pb] = [VERSION.exec(a), VERSION.exec(b)];
  if (!pa || !pb) throw new Error(`not a release version: ${pa ? b : a}`);
  for (let i = 1; i <= 3; i++) if (Number(pa[i]) !== Number(pb[i])) return Number(pa[i]) - Number(pb[i]);
  const rc = (m) => (m[4] === undefined ? Infinity : Number(m[4]));
  return rc(pa) === rc(pb) ? 0 : rc(pa) < rc(pb) ? -1 : 1;
}

/**
 * Whether the feed's ring state RINGS (rings.json, the authority for what each server ring
 * offers) lets RING's floating tags name VERSION now: the server ring's full version, the one
 * every server in it is offered, is exactly VERSION, and the servers' stop switch is off.
 * A partial rollout of VERSION is not enough, and neither is a ring that has since moved on
 * (its own promotion moves the tags). Returns { ok, note }.
 */
export function ringAllows(rings, ring, version) {
  let state;
  try {
    state = validateRings(rings);
  } catch (error) {
    return { ok: false, note: `the feed's rings.json is unreadable (${error.message})` };
  }
  if (state.serverStop) return { ok: false, note: "the servers are stopped (serverStop); no tag moves" };
  const entry = state.server?.[ring];
  if (entry?.version === version) return { ok: true, note: `server ${ring} ring offers ${version} to everyone` };
  const rollout = entry?.rollout?.version === version ? ` (${version} is only at ${entry.rollout.percent}%)` : "";
  return {
    ok: false,
    note: `the server ${ring} ring offers ${entry?.version ?? "nothing"} to everyone, not ${version}${rollout}; no tag moves`,
  };
}

/** The live rings.json, read with tools/deploy/feed-r2.sh read-rings (read-only; fails closed). */
export function readLiveRings() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-rings-"));
  try {
    const out = join(dir, "rings.json");
    execFileSync("bash", [fileURLToPath(new URL("../deploy/feed-r2.sh", import.meta.url)), "read-rings", out], {
      stdio: ["ignore", "ignore", "inherit"],
    });
    return JSON.parse(readFileSync(out, "utf8"));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** The floating tags RING's promotion of VERSION moves. */
export function tagsFor(ring, version) {
  const m = VERSION.exec(version);
  if (!m) throw new Error(`not a release version: ${version}`);
  if (ring === "stable") {
    if (m[4] !== undefined) throw new Error(`stable never takes a prerelease (${version})`);
    return ["latest", `${m[1]}.${m[2]}`];
  }
  if (ring === "preview") return ["preview"];
  throw new Error(`the ${ring} ring has no floating tag; pin a version instead`);
}

/**
 * What to do with TAG, which names CURRENT (a version, or null when the tag does not exist),
 * for VERSION at DIGEST (currentDigest: what the tag names now).
 */
export function decide(tag, { version, digest, current, currentDigest }) {
  if (current === null || current === undefined) return { tag, action: "set" };
  if (currentDigest === digest) return { tag, action: "keep", note: `already ${current}` };
  const order = compareVersions(version, current);
  if (order < 0) return { tag, action: "refuse", note: `names ${current}, newer than ${version}; never moved back` };
  if (order === 0) return { tag, action: "refuse", note: `names other bytes of ${current}; not replaced` };
  return { tag, action: "move", note: `moved from ${current}` };
}

/** The version the manifest at REFERENCE says it is, or null when there is none. */
async function versionOf(registry, reference) {
  const found = await registry.manifest(reference);
  if (!found) return { found: null };
  const manifest = JSON.parse(found.raw.toString("utf8"));
  let version = manifest.annotations?.[VERSION_ANNOTATION];
  if (!version && manifest.config) {
    const config = JSON.parse((await registry.blob(manifest.config.digest)).toString("utf8"));
    version = config.config?.Labels?.[VERSION_ANNOTATION];
  }
  if (!version) throw new Error(`${registry.image}:${reference} does not say its version`);
  return { found, version };
}

/**
 * Move RING's floating tags to VERSION at DIGEST. READRINGS returns the feed's current
 * rings.json; it is called before anything is read from the registry and again at the write
 * boundary, inside REGISTRY.tag after its preparatory reads and immediately before every PUT it
 * sends (a retry included). A refusal stops the move there, with no mutating request sent for
 * that tag (tags already written stay: they named the ring's version when they were written,
 * and the ring never moves back). A dry run checks once per tag it would write.
 */
export async function move({ registry, ring, version, digest, readRings, dryRun = false, say = () => {} }) {
  if (typeof readRings !== "function") throw new Error("move needs the feed's live ring state (readRings)");
  const authorize = async () => {
    const verdict = ringAllows(await readRings(), ring, version);
    if (!verdict.ok) throw new Error(verdict.note);
    return verdict.note;
  };
  const tags = tagsFor(ring, version);
  say(`ring: ${await authorize()}`);
  const target = await versionOf(registry, digest);
  if (!target.found) throw new Error(`${registry.image}@${digest} does not exist`);
  if (target.version !== version) throw new Error(`${digest} is version ${target.version}, not ${version}`);
  const results = [];
  for (const tag of tags) {
    const now = await versionOf(registry, tag);
    const decision = decide(tag, { version, digest, current: now.version ?? null, currentDigest: now.found?.digest });
    if (decision.action === "set" || decision.action === "move") {
      if (dryRun) await authorize();
      else await registry.tag(digest, tag, { floating: true, beforeWrite: authorize });
    }
    say(`${tag}: ${decision.action === "set" ? "set" : decision.note}${dryRun ? " (dry run)" : ""}`);
    results.push(decision);
  }
  return results;
}

async function main() {
  const [command, ...rest] = process.argv.slice(2);
  const { values } = parseArgs({
    args: rest,
    options: {
      image: { type: "string" },
      ring: { type: "string" },
      version: { type: "string" },
      digest: { type: "string" },
      "dry-run": { type: "boolean", default: false },
    },
  });
  if (command !== "move" || !values.image || !values.ring || !values.version || !values.digest) {
    process.stderr.write("usage: floating-tags.mjs move --image REPO --ring stable|preview --version V --digest D\n");
    process.exit(2);
  }
  const results = await move({
    registry: new Registry(values.image),
    ring: values.ring,
    version: values.version,
    digest: values.digest,
    readRings: readLiveRings,
    dryRun: values["dry-run"],
    say: (line) => process.stdout.write(`${line}\n`),
  });
  for (const r of results.filter((r) => r.action === "refuse"))
    process.stdout.write(`::error::${values.image}:${r.tag} ${r.note}\n`);
  process.exit(results.some((r) => r.action === "refuse") ? 1 : 0);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href)
  main().catch((error) => {
    process.stderr.write(`floating-tags: ${error instanceof Error ? error.message : String(error)}\n`);
    process.exit(1);
  });
