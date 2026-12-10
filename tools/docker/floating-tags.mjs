#!/usr/bin/env node
/**
 * The server image's floating tags (#1866): `latest` and `X.Y` follow the update feed's server
 * `stable` ring, `preview` its `preview` ring. Desktop feed (promote) dispatches Release (image
 * tags) when it takes the server channel's ring to 100%; a rollout below 100% or a halt moves
 * nothing. A floating tag never moves to an older version, and the `internal` ring has none
 * (pin a version instead).
 *
 *   node tools/docker/floating-tags.mjs move --image REPO --ring stable|preview --version X.Y.Z[-rc.N]
 *     --digest sha256:INDEX [--dry-run]
 *
 * prints one line per tag: `TAG: moved from VERSION`, `TAG: set`, `TAG: already VERSION` or the
 * refusal, and exits 1 when any tag was refused (the others still move). The version a tag
 * names now is read from its index's org.opencontainers.image.version annotation.
 */
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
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

export async function move({ registry, ring, version, digest, dryRun = false, say = () => {} }) {
  const tags = tagsFor(ring, version);
  const target = await versionOf(registry, digest);
  if (!target.found) throw new Error(`${registry.image}@${digest} does not exist`);
  if (target.version !== version) throw new Error(`${digest} is version ${target.version}, not ${version}`);
  const results = [];
  for (const tag of tags) {
    const now = await versionOf(registry, tag);
    const decision = decide(tag, { version, digest, current: now.version ?? null, currentDigest: now.found?.digest });
    if (!dryRun && (decision.action === "set" || decision.action === "move"))
      await registry.tag(digest, tag, { floating: true });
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
