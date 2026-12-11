#!/usr/bin/env node
/**
 * Retention for the server image's GHCR package (#1867): which package versions to delete, from
 * a recorded listing, so a dry run and a real run of the same listing choose the same versions.
 *
 *   node tools/docker/ghcr-retention.mjs collect --image ghcr.io/OWNER/NAME --repo OWNER/REPO --out listing.json
 *   node tools/docker/ghcr-retention.mjs plan --listing listing.json --out plan.json [--summary FILE]
 *   node tools/docker/ghcr-retention.mjs delete --image ghcr.io/OWNER/NAME --repo OWNER/REPO --plan plan.json [--summary FILE]
 *   node tools/docker/ghcr-retention.mjs present --image ghcr.io/OWNER/NAME --digest sha256:INDEX
 *
 * `collect` reads (GH_TOKEN, REGISTRY_USER/REGISTRY_TOKEN): every version of the user-owned
 * package (id, digest, tags, times), each version's manifest (an index's children, an OCI
 * `subject`), and every release with the image records in its notes, drafts included. The time
 * it was collected is the plan's "now".
 *
 * `plan` is pure. A root is a version that no index lists and that refers to nothing: an image
 * index, or a lone manifest. Its group is itself, its children, and every signature and
 * attestation that refers to any of them (an OCI `subject`, or a `sha256-HEX[.sig|.att|.sbom]`
 * tag, cosign's and the referrers API's fallback), transitively. Groups are deleted whole.
 *
 *   deleted  an untagged root older than RETENTION.untaggedDays that no release record names;
 *            a root tagged only `X.Y.Z-rc.N` once release vX.Y.Z has been published for
 *            RETENTION.rcDays, unless it is line X.Y's last rc in the package
 *   kept     anything else: a final (`X.Y.Z`), a floating tag's target (`latest`, `X.Y`,
 *            `preview`), any other tag, and any root a release record names, except an rc
 *            chosen above; and anything a kept version lists or refers to
 *
 * A version a kept one depends on is never deleted, and a signature or attestation is never
 * deleted unless its subject is (its whole group goes, referrers first, then the root, then its
 * children). Versions in no group (a referrer whose subject is not in the package) are reported
 * and left alone.
 *
 * `delete` first collects the package, its manifests and the releases again and plans them
 * afresh: if any planned version would no longer be deleted (a new release record, a new kept
 * index or referrer that holds it, a new tag) it refuses the whole plan and deletes nothing.
 * Then it deletes in the plan's order, re-reading each version immediately before its delete,
 * and stops at the first change or failure. It runs inside the release-draft-writes queue with
 * the image record and tag writers, so none of those names a version between the recheck and
 * its delete; ghcr-retention.yml says exactly what that queue does not cover (other package and
 * release writers), which is why deleting is an explicitly dispatched maintenance action there,
 * never a scheduled one. Every run writes what it chose or deleted to the job summary.
 *
 * `present` exits 0 when an image index and every manifest it lists are in the registry (the
 * record job's check that retention has not deleted the image it is about to record).
 */
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { parseImage, Registry } from "./registry.mjs";

/** The numbers #1867 proposed and its owner accepted. */
export const RETENTION = { untaggedDays: 14, rcDays: 30 };

const DAY = 86_400_000;
const RC = /^(\d+)\.(\d+)\.(\d+)-rc\.(\d+)$/;
const REFERRER_TAG = /^sha256-([0-9a-f]{64})(?:\.(?:sig|att|sbom))?$/;
const RECORD = /<!-- orrery-image-run: \d+ (sha256:[0-9a-f]{64}) -->/g;

/** The image index digests a release's notes record. */
export function recordsIn(body) {
  return [...(body ?? "").matchAll(RECORD)].map((m) => m[1]);
}

const rcOrder = (a, b) => {
  const [x, y] = [RC.exec(a), RC.exec(b)];
  for (let i = 1; i <= 4; i++) if (Number(x[i]) !== Number(y[i])) return Number(x[i]) - Number(y[i]);
  return 0;
};

/** What LISTING's retention deletes. Throws on a listing it cannot judge safely. */
export function plan(listing, policy = RETENTION) {
  const now = Date.parse(listing.collectedAt);
  if (!Number.isFinite(now)) throw new Error("the listing has no collection time");
  const versions = new Map();
  for (const version of listing.versions) {
    if (versions.has(version.digest)) throw new Error(`two package versions hold ${version.digest}`);
    if (!listing.manifests[version.digest]) throw new Error(`no manifest was read for ${version.digest}`);
    versions.set(version.digest, version);
  }

  // Who refers to what: an index lists children; a referrer names its subject.
  const subjectOf = (digest) => {
    const fromTag = versions
      .get(digest)
      .tags.map((t) => REFERRER_TAG.exec(t))
      .find(Boolean);
    return listing.manifests[digest].subject ?? (fromTag ? `sha256:${fromTag[1]}` : null);
  };
  const children = (digest) => (listing.manifests[digest].children ?? []).filter((c) => versions.has(c));
  const referrers = new Map();
  const listed = new Set();
  for (const digest of versions.keys()) {
    const subject = subjectOf(digest);
    if (subject) referrers.set(subject, [...(referrers.get(subject) ?? []), digest]);
    for (const child of children(digest)) listed.add(child);
  }
  const group = (root) => {
    const members = new Set([root]);
    for (const digest of members) {
      for (const child of children(digest)) members.add(child);
      for (const referrer of referrers.get(digest) ?? []) members.add(referrer);
    }
    return members;
  };
  const roots = [...versions.keys()].filter((d) => !listed.has(d) && !subjectOf(d)).sort();

  // What the releases say: records, and when each final was published.
  const recorded = new Map();
  const finals = new Map();
  for (const release of listing.releases) {
    for (const digest of release.records) recorded.set(digest, [...(recorded.get(digest) ?? []), release.name]);
    if (!release.draft && !release.prerelease && release.publishedAt) finals.set(release.name, release.publishedAt);
  }
  const lastRc = new Map();
  for (const version of versions.values())
    for (const tag of version.tags) {
      const m = RC.exec(tag);
      const line = m && `${m[1]}.${m[2]}`;
      if (m && (!lastRc.has(line) || rcOrder(tag, lastRc.get(line)) > 0)) lastRc.set(line, tag);
    }

  const verdicts = new Map();
  for (const root of roots) {
    const { tags, created, updated } = versions.get(root);
    const own = tags.filter((t) => !REFERRER_TAG.test(t));
    const age = (now - Math.max(Date.parse(created), Date.parse(updated ?? created))) / DAY;
    let verdict = { delete: false, reason: "" };
    if (own.length === 0) {
      if (recorded.has(root)) verdict.reason = `untagged, recorded by ${recorded.get(root).join(", ")}`;
      else if (!(age >= policy.untaggedDays)) verdict.reason = `untagged, ${Math.floor(age)} days old`;
      else verdict = { delete: true, reason: `untagged for ${Math.floor(age)} days, no record names it` };
    } else if (own.every((t) => RC.test(t)) && (recorded.get(root) ?? []).some((name) => !RC.test(name.slice(1)))) {
      verdict.reason = `recorded by ${recorded.get(root).join(", ")}`;
    } else if (own.every((t) => RC.test(t))) {
      const reasons = own.map((tag) => {
        const m = RC.exec(tag);
        const final = `v${m[1]}.${m[2]}.${m[3]}`;
        const since = finals.has(final) ? (now - Date.parse(finals.get(final))) / DAY : -1;
        if (lastRc.get(`${m[1]}.${m[2]}`) === tag) return [false, `${tag} is line ${m[1]}.${m[2]}'s last rc`];
        if (since < 0) return [false, `${tag}: ${final} is not published`];
        if (!(since >= policy.rcDays)) return [false, `${tag}: ${final} published ${Math.floor(since)} days ago`];
        return [true, `${tag}: ${final} published ${Math.floor(since)} days ago`];
      });
      verdict = reasons.every(([ok]) => ok)
        ? { delete: true, reason: reasons.map(([, r]) => r).join("; ") }
        : { delete: false, reason: reasons.find(([ok]) => !ok)[1] };
    } else verdict.reason = `tagged ${own.join(", ")}`;
    verdicts.set(root, verdict);
  }

  // A chosen image's own versions: its group, less what a kept image shares (an identical
  // per-architecture manifest, say). Choosing them must leave no other version without a child or
  // a subject; an image that would is kept whole. Repeated until nothing changes.
  const groups = new Map(roots.map((root) => [root, group(root)]));
  const kept = new Set();
  for (const [root, members] of groups) if (!verdicts.get(root).delete) for (const d of members) kept.add(d);
  const owned = new Map();
  for (let changed = true; changed;) {
    changed = false;
    owned.clear();
    for (const [root, members] of groups) {
      if (!verdicts.get(root).delete) continue;
      const own = new Set([...members].filter((d) => !kept.has(d)));
      const broken = [...versions.keys()].find(
        (v) => !own.has(v) && (children(v).some((c) => own.has(c)) || own.has(subjectOf(v))),
      );
      if (broken) {
        verdicts.set(root, { delete: false, reason: `${broken} depends on it` });
        for (const d of members) kept.add(d);
        changed = true;
      } else owned.set(root, own);
    }
  }

  const grouped = new Set([...groups.values()].flatMap((members) => [...members]));
  const orphans = [...versions.keys()].filter((d) => !grouped.has(d)).sort();
  const remove = [];
  for (const [root, members] of owned) {
    // Referrers first, then the root, then its children: an interruption never
    // leaves a signature or attestation without its subject.
    const order = [...members].sort((a, b) => {
      const rank = (d) => (d === root ? 1 : subjectOf(d) ? 0 : 2);
      return rank(a) - rank(b) || a.localeCompare(b);
    });
    for (const digest of order) {
      const { id, tags } = versions.get(digest);
      remove.push({ id, digest, tags: [...tags].sort(), root, reason: verdicts.get(root).reason });
    }
  }
  return {
    collectedAt: listing.collectedAt,
    policy,
    delete: remove,
    kept: roots.filter((r) => !verdicts.get(r).delete).map((root) => ({ root, reason: verdicts.get(root).reason })),
    orphans,
  };
}

/** The plan as Markdown, for the job summary. */
export function render(result, { title = "GHCR retention plan", done } = {}) {
  const lines = [`### ${title}`, ""];
  lines.push(
    `Listing of ${result.collectedAt}; untagged after ${result.policy.untaggedDays} days, rcs ${result.policy.rcDays} days after their final.`,
    "",
  );
  if (!result.delete.length) lines.push("Nothing to delete.", "");
  else {
    lines.push("| Version | Digest | Tags | Image | Why |", "| --- | --- | --- | --- | --- |");
    for (const item of result.delete)
      lines.push(
        `| ${item.id}${done?.has(item.id) ? " (deleted)" : ""} | \`${item.digest.slice(0, 19)}\` | ${item.tags.join(", ") || "-"} | \`${item.root.slice(0, 19)}\` | ${item.reason} |`,
      );
    lines.push("");
  }
  lines.push(`Kept: ${result.kept.length} image(s).`);
  if (result.orphans.length)
    lines.push(`Left alone, referring to nothing in the package: ${result.orphans.map((d) => `\`${d}\``).join(", ")}.`);
  return `${lines.join("\n")}\n`;
}

/** The GitHub REST API with GH_TOKEN. */
function github(fetchImpl = globalThis.fetch) {
  const base = process.env.GITHUB_API_URL ?? "https://api.github.com";
  return async (method, path, { ok = [200] } = {}) => {
    const response = await fetchImpl(`${base}${path}`, {
      method,
      headers: {
        accept: "application/vnd.github+json",
        "x-github-api-version": "2022-11-28",
        ...(process.env.GH_TOKEN ? { authorization: `Bearer ${process.env.GH_TOKEN}` } : {}),
      },
    });
    if (response.status === 404 && ok.includes(404)) return null;
    if (!ok.includes(response.status)) {
      const error = new Error(`${method} ${path}: HTTP ${response.status} ${(await response.text()).slice(0, 300)}`);
      error.status = response.status;
      throw error;
    }
    return response.status === 204 ? null : response.json();
  };
}

const packagePath = (image) => {
  const { name } = parseImage(image);
  const [owner, ...rest] = name.split("/");
  return `/users/${owner}/packages/container/${encodeURIComponent(rest.join("/"))}`;
};

/** Every page of PATH (per_page=100). */
async function pages(api, path, { ok } = {}) {
  const all = [];
  for (let page = 1; ; page++) {
    const batch = await api("GET", `${path}${path.includes("?") ? "&" : "?"}per_page=100&page=${page}`, { ok });
    if (batch === null) return null;
    all.push(...batch);
    if (batch.length < 100) return all;
  }
}

/** Read the package, its manifests and the releases into a listing. */
export async function collect({ image, repo, api = github(), registry = new Registry(image), now = new Date() }) {
  const collectedAt = now.toISOString();
  const listing = { image, collectedAt, versions: [], manifests: {}, releases: [] };
  const versions = await pages(api, `${packagePath(image)}/versions`, { ok: [200, 404] });
  if (versions === null) return { ...listing, note: "the package does not exist yet" };
  for (const v of versions) {
    listing.versions.push({
      id: v.id,
      digest: v.name,
      tags: v.metadata?.container?.tags ?? [],
      created: v.created_at,
      updated: v.updated_at,
    });
    const manifest = await registry.manifest(v.name);
    if (!manifest) throw new Error(`version ${v.id} (${v.name}) is listed but its manifest cannot be read`);
    if (manifest.digest !== v.name) throw new Error(`the registry answered ${v.name} with ${manifest.digest}`);
    const json = JSON.parse(manifest.raw.toString("utf8"));
    listing.manifests[v.name] = {
      mediaType: json.mediaType ?? manifest.mediaType,
      children: (json.manifests ?? []).map((m) => m.digest),
      subject: json.subject?.digest ?? null,
    };
  }
  for (const r of await pages(api, `/repos/${repo}/releases`))
    listing.releases.push({
      name: r.name,
      draft: r.draft,
      prerelease: r.prerelease,
      publishedAt: r.published_at,
      records: recordsIn(r.body),
    });
  return listing;
}

/**
 * What changed between the plan RESULT and FRESH, a plan of the package, releases and records as
 * they are now: every planned version that is still there but that the fresh plan no longer
 * deletes with the same digest and tags (a new release record, a new kept index or referrer, a
 * new tag). Versions already gone are not drift (an interrupted run's), and neither is a version
 * still deleted under another root (its group lost a member already deleted). Returns
 * { drift: [lines], gone: Set(ids) }.
 */
export function driftOf(result, fresh, listing) {
  const now = new Map(fresh.delete.map((item) => [item.id, item]));
  const present = new Set(listing.versions.map((v) => v.id));
  const drift = [];
  const gone = new Set();
  for (const item of result.delete) {
    if (!present.has(item.id)) {
      gone.add(item.id);
      continue;
    }
    const again = now.get(item.id);
    const kept = fresh.kept.find((k) => k.root === item.root);
    if (!again)
      drift.push(
        `${item.id} ${item.digest}: no longer deleted (${kept ? kept.reason : "now part of a kept image or tagged"})`,
      );
    else if (again.digest !== item.digest || again.tags.join(",") !== item.tags.join(","))
      drift.push(`${item.id} ${item.digest}: now ${again.digest} tagged ${again.tags.join(", ") || "-"}`);
  }
  return { drift, gone };
}

/**
 * Delete PLAN's versions. Before the first delete the whole protection graph is computed again
 * from the package, its manifests and every release's records as they are now (READLISTING,
 * `collect` by default), and the whole plan is refused, nothing deleted, if any planned version
 * would no longer be deleted (driftOf). Then, immediately before each delete, that version is
 * read again and the run stops if its digest or tags changed. The caller runs this inside the
 * release-draft-writes queue, which every image record and tag writer is in, so nothing can
 * name a version between the recheck and its delete. Returns the deleted ids.
 */
export async function remove(
  result,
  {
    image,
    repo,
    api = github(),
    registry,
    now = new Date(),
    readListing = () => collect({ image, repo, api, registry: registry ?? new Registry(image), now }),
    say = () => {},
    done = new Set(),
  },
) {
  const path = packagePath(image);
  if (result.delete.length) {
    const listing = await readListing();
    const { drift, gone } = driftOf(result, plan(listing, result.policy), listing);
    if (drift.length)
      throw new Error(
        `the protection graph changed since the plan (listing of ${listing.collectedAt}); nothing deleted:\n${drift.join("\n")}`,
      );
    say(`rechecked against the package and releases of ${listing.collectedAt}: no drift`);
    for (const id of gone) say(`${id}: already gone`);
  }
  for (const item of result.delete) {
    const v = await api("GET", `${path}/versions/${item.id}`, { ok: [200, 404] });
    if (!v) {
      say(`${item.id} ${item.digest}: already gone`);
      continue;
    }
    const tags = [...(v.metadata?.container?.tags ?? [])].sort();
    if (v.name !== item.digest || tags.join(",") !== item.tags.join(","))
      throw new Error(
        `version ${item.id} changed since the plan (${v.name} tagged ${tags.join(", ") || "-"}); stopped, ${done.size} deleted`,
      );
    await api("DELETE", `${path}/versions/${item.id}`, { ok: [204] }).catch((error) => {
      if (error.status !== 403) throw error;
      throw new Error(
        `${error.message}. GITHUB_TOKEN deletes package versions only when this repository has the Admin role in the package's "Manage Actions access" (a one-time owner setting, docs/RELEASING.md)`,
      );
    });
    done.add(item.id);
    say(`${item.id} ${item.digest}: deleted`);
  }
  return done;
}

/**
 * Whether the image index DIGEST and every manifest it lists can still be read from REGISTRY.
 * Release (server image)'s record job asks this inside the release-draft-writes queue, so a
 * record never names an image retention has deleted (that run fails, and its reconcile builds
 * the image again).
 */
export async function present(registry, digest) {
  const index = await registry.manifest(digest);
  if (!index || index.digest !== digest) return { ok: false, note: `${digest} is not in the registry` };
  const json = JSON.parse(index.raw.toString("utf8"));
  for (const child of (json.manifests ?? []).map((m) => m.digest)) {
    const found = await registry.manifest(child);
    if (!found || found.digest !== child)
      return { ok: false, note: `${digest} lists ${child}, which is not in the registry` };
  }
  return { ok: true, note: `${digest} and its ${(json.manifests ?? []).length} manifest(s) are in the registry` };
}

async function main() {
  const { positionals, values } = parseArgs({
    allowPositionals: true,
    options: {
      image: { type: "string" },
      repo: { type: "string" },
      out: { type: "string" },
      listing: { type: "string" },
      plan: { type: "string" },
      summary: { type: "string" },
      digest: { type: "string" },
    },
  });
  const say = (line) => process.stdout.write(`${line}\n`);
  const summary = (text) => values.summary && appendFileSync(values.summary, text);
  switch (positionals[0]) {
    case "collect": {
      const listing = await collect({ image: values.image, repo: values.repo });
      writeFileSync(values.out, `${JSON.stringify(listing, null, 2)}\n`);
      say(
        `${listing.versions.length} versions, ${listing.releases.length} releases${listing.note ? `: ${listing.note}` : ""}`,
      );
      return 0;
    }
    case "plan": {
      const result = plan(JSON.parse(readFileSync(values.listing, "utf8")));
      writeFileSync(values.out, `${JSON.stringify(result, null, 2)}\n`);
      summary(render(result));
      say(render(result));
      return 0;
    }
    case "delete": {
      const result = JSON.parse(readFileSync(values.plan, "utf8"));
      const done = new Set();
      try {
        await remove(result, { image: values.image, repo: values.repo, say, done });
      } finally {
        summary(
          render(result, { title: `GHCR retention: ${done.size} of ${result.delete.length} version(s) deleted`, done }),
        );
      }
      return 0;
    }
    case "present": {
      const verdict = await present(new Registry(values.image), values.digest);
      say(verdict.note);
      return verdict.ok ? 0 : 1;
    }
    default:
      process.stderr.write("usage: ghcr-retention.mjs collect|plan|delete|present (see the header)\n");
      return 2;
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href)
  main().then(
    (code) => process.exit(code),
    (error) => {
      process.stderr.write(`ghcr-retention: ${error.message}\n`);
      process.exit(1);
    },
  );
