#!/usr/bin/env node
/**
 * The few OCI registry operations the server image's release needs (#1865, #1866), over the
 * registry HTTP API with Node alone: no docker/* action, no third-party tool.
 *
 *   node tools/docker/registry.mjs push-archive --image REPO FILE.tar
 *       push one image from an OCI archive (buildx `--output type=oci,dest=FILE`, or
 *       `type=docker,dest=FILE`, whose archive is also an OCI layout) by digest, no tag;
 *       prints digest= and platform=
 *   node tools/docker/registry.mjs index --image REPO --manifest DIGEST [--manifest DIGEST ...]
 *       push the multi-architecture index of those image manifests by digest, no tag; the same
 *       manifests always give the same index bytes, so a rerun gives the same digest. Prints digest=
 *   node tools/docker/registry.mjs tag --image REPO --digest DIGEST --tag TAG [--floating]
 *       point TAG at DIGEST. Without --floating this client never moves the tag: an existing
 *       TAG at other bytes is refused, and the tag is read back after the PUT. That is a
 *       check-then-PUT, not an atomic registry guarantee: it protects tags against this
 *       workflow, whose runs for one version are serialized, but not against another writer
 *       with write access to the package between the check and the PUT (the registry enforces
 *       no tag lock). Consumers pin the recorded index digest. With --floating it may move
 *       (#1866's floating tags; the caller decides that the move goes forward). Prints digest=
 *       and moved=true|false
 *   node tools/docker/registry.mjs resolve --image REPO --tag TAG
 *       print digest= for TAG, or nothing when it does not exist
 *
 * REPO is the image name with its registry, for example ghcr.io/cschadewitz/orrery-server.
 * Credentials come from REGISTRY_USER and REGISTRY_TOKEN (GitHub Actions: the actor and
 * GITHUB_TOKEN with packages: write); without them every request is anonymous. They are bound
 * to CREDENTIAL_ORIGINS: only HTTPS, only https://ghcr.io for ghcr.io, and the token realm, every
 * absolute upload location and every redirect is checked before a credential goes with it. A
 * blob read may follow a redirect elsewhere (GHCR serves blobs from its storage), but only over
 * HTTPS and with no credential.
 */
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

export const MEDIA = {
  index: "application/vnd.oci.image.index.v1+json",
  manifest: "application/vnd.oci.image.manifest.v1+json",
  dockerList: "application/vnd.docker.distribution.manifest.list.v2+json",
  dockerManifest: "application/vnd.docker.distribution.manifest.v2+json",
};
const ACCEPT = [MEDIA.index, MEDIA.manifest, MEDIA.dockerList, MEDIA.dockerManifest].join(", ");
// The image labels the index repeats as annotations, so a registry shows them for the index.
const ANNOTATIONS = ["title", "description", "source", "url", "licenses", "version", "revision", "created"].map(
  (key) => `org.opencontainers.image.${key}`,
);

export const sha256 = (bytes) => `sha256:${createHash("sha256").update(bytes).digest("hex")}`;

/** REPO -> {registry, name}: ghcr.io/owner/image -> ghcr.io, owner/image. */
export function parseImage(image) {
  const match = /^([a-z0-9.-]+(?::\d+)?)\/([a-z0-9._/-]+)$/.exec(image ?? "");
  if (!match) throw new Error(`not an image name with its registry: ${image}`);
  return { registry: match[1], name: match[2] };
}

/** The files of a tar archive by name (ustar and PAX names), as Buffers. */
export function readTar(bytes) {
  const files = new Map();
  let offset = 0;
  let paxPath;
  while (offset + 512 <= bytes.length) {
    const header = bytes.subarray(offset, offset + 512);
    if (header.every((b) => b === 0)) break;
    const field = (start, length) =>
      header
        .subarray(start, start + length)
        .toString("utf8")
        .replace(/\0.*$/s, "");
    const size = parseInt(field(124, 12).trim() || "0", 8);
    const type = field(156, 1) || "0";
    const prefix = field(345, 155);
    const name = paxPath ?? (prefix ? `${prefix}/${field(0, 100)}` : field(0, 100));
    const body = bytes.subarray(offset + 512, offset + 512 + size);
    paxPath = undefined;
    if (type === "x") {
      for (const record of body.toString("utf8").split("\n")) {
        const m = /^\d+ path=(.*)$/.exec(record);
        if (m) paxPath = m[1];
      }
    } else if (type === "0" || type === "") {
      files.set(name.replace(/^\.\//, ""), Buffer.from(body));
    }
    offset += 512 + Math.ceil(size / 512) * 512;
  }
  return files;
}

/** The one image in an OCI archive: {manifest bytes, manifest, blobs (digest -> Buffer)}. */
export function imageFromArchive(bytes) {
  const files = readTar(bytes);
  const blob = (digest) => {
    const data = files.get(`blobs/${digest.replace(":", "/")}`);
    if (!data) throw new Error(`the archive has no blob ${digest}`);
    if (sha256(data) !== digest) throw new Error(`blob ${digest} does not match its digest`);
    return data;
  };
  const top = JSON.parse(files.get("index.json")?.toString("utf8") ?? "null");
  if (!top?.manifests) throw new Error("not an OCI archive (no index.json)");
  let descriptors = top.manifests;
  // A single-platform build's index.json may name a nested index; open it once.
  if (descriptors.length === 1 && [MEDIA.index, MEDIA.dockerList].includes(descriptors[0].mediaType))
    descriptors = JSON.parse(blob(descriptors[0].digest).toString("utf8")).manifests;
  const images = descriptors.filter((d) => [MEDIA.manifest, MEDIA.dockerManifest].includes(d.mediaType));
  if (images.length !== 1) throw new Error(`the archive holds ${images.length} images, not one`);
  const raw = blob(images[0].digest);
  const manifest = JSON.parse(raw.toString("utf8"));
  const blobs = new Map();
  for (const d of [manifest.config, ...manifest.layers]) blobs.set(d.digest, blob(d.digest));
  return { raw, digest: images[0].digest, mediaType: images[0].mediaType, manifest, blobs };
}

/**
 * Where this client's credentials may go, per registry: the origins that may receive the Basic
 * credentials (the token realm) and the bearer token (the registry API). Narrow on purpose:
 * GHCR serves both from https://ghcr.io. Every request URL, token realm, absolute upload location
 * and redirect is checked against it before a credential is attached; nothing else ever gets one.
 */
export const CREDENTIAL_ORIGINS = Object.freeze({ "ghcr.io": Object.freeze(["https://ghcr.io"]) });
const MAX_REDIRECTS = 5;

/** A registry client for one repository, with the Docker token flow. */
export class Registry {
  /**
   * OPTIONS: user and token (default REGISTRY_USER, REGISTRY_TOKEN), fetch (the transport, for
   * tests), origins (default CREDENTIAL_ORIGINS). The image's registry must be in ORIGINS, and
   * every origin there must be HTTPS: there is no plain-HTTP or unlisted registry.
   */
  constructor(
    image,
    {
      user = process.env.REGISTRY_USER,
      token = process.env.REGISTRY_TOKEN,
      fetch: f,
      origins = CREDENTIAL_ORIGINS,
    } = {},
  ) {
    Object.assign(this, parseImage(image));
    this.image = image;
    this.credentials = user && token ? Buffer.from(`${user}:${token}`).toString("base64") : null;
    this.fetch = f ?? globalThis.fetch;
    this.bearer = null;
    this.base = `https://${this.registry}`;
    const listed = Object.hasOwn(origins, this.registry) ? origins[this.registry] : [];
    this.origins = new Set();
    for (const origin of listed) {
      const url = new URL(origin);
      if (url.protocol !== "https:" || url.origin !== origin)
        throw new Error(`${this.registry}: a credential-bearing origin must be an HTTPS origin, not ${origin}`);
      this.origins.add(origin);
    }
    if (!this.origins.has(this.base))
      throw new Error(
        `${this.registry} has no configured credential-bearing origin (${this.base}); refusing to talk to it`,
      );
  }

  /** Whether URL may receive this client's credentials: HTTPS, no userinfo, an approved origin. */
  approved(url) {
    return url.protocol === "https:" && !url.username && !url.password && this.origins.has(url.origin);
  }

  /** TARGET (an absolute URL, or a path under /v2/NAME) as a URL that may carry credentials. */
  destination(target, what = "a request") {
    const url = new URL(target.startsWith("/") ? `/v2/${this.name}${target}` : target, this.base);
    if (!this.approved(url))
      throw new Error(`${this.image}: refusing ${what} to ${url.origin}, not an approved destination for credentials`);
    return url;
  }

  /** An upload Location header, relative to FROM, checked before anything is sent to it. */
  location(header, from) {
    if (!header) throw new Error(`${this.image}: the registry gave no upload location`);
    return this.destination(new URL(header, from).href, "an upload location");
  }

  /**
   * Send METHOD to TARGET with the bearer token. Redirects are followed by hand, at most
   * MAX_REDIRECTS: to an approved origin with the token; elsewhere only when BLOB (a blob read),
   * over HTTPS and with no credential at all from then on; any other redirect is refused.
   * BEFORESEND (optional, async) runs immediately before every request this sends: the first,
   * each redirect hop and the resend after a 401 and a fresh token. When it throws, nothing more
   * is sent.
   */
  async request(method, target, { headers = {}, body, ok = [200], blob = false, beforeSend } = {}) {
    const first = this.destination(target);
    const send = async () => {
      let url = first;
      let credentialed = true;
      for (let hop = 0; ; hop += 1) {
        if (beforeSend) await beforeSend();
        const auth = credentialed && this.bearer ? { authorization: `Bearer ${this.bearer}` } : {};
        const response = await this.fetch(url.href, {
          method,
          headers: { ...headers, ...auth },
          body,
          redirect: "manual",
        });
        if (![301, 302, 303, 307, 308].includes(response.status)) return { response, credentialed };
        if (hop >= MAX_REDIRECTS) throw new Error(`${method} ${first.href}: more than ${MAX_REDIRECTS} redirects`);
        const next = new URL(response.headers.get("location") ?? "", url);
        if (credentialed && this.approved(next)) url = next;
        else if (
          blob &&
          (method === "GET" || method === "HEAD") &&
          next.protocol === "https:" &&
          !next.username &&
          !next.password
        ) {
          url = next;
          credentialed = false;
        } else
          throw new Error(
            `${method} ${first.href}: refusing a redirect to ${next.origin}, not an approved destination`,
          );
      }
    };
    let { response, credentialed } = await send();
    if (response.status === 401 && credentialed) {
      await this.authenticate(response.headers.get("www-authenticate"));
      ({ response } = await send());
    }
    if (!ok.includes(response.status)) {
      const text = await response.text().catch(() => "");
      const error = new Error(`${method} ${first.href}: HTTP ${response.status} ${text.slice(0, 300)}`);
      error.status = response.status;
      throw error;
    }
    return response;
  }

  /** The Docker token flow; the realm must be an approved destination before credentials go to it. */
  async authenticate(challenge) {
    const fields = Object.fromEntries(
      [...(challenge ?? "").matchAll(/(\w+)="([^"]*)"/g)].map(([, key, value]) => [key, value]),
    );
    if (!/^Bearer /i.test(challenge ?? "") || !fields.realm)
      throw new Error(`${this.image}: the registry asks for authentication it cannot be given (${challenge})`);
    let url;
    try {
      url = new URL(fields.realm);
    } catch {
      throw new Error(`${this.image}: the token realm is not a URL (${fields.realm})`);
    }
    if (!this.approved(url))
      throw new Error(
        `${this.image}: refusing the token realm ${url.origin}, not an approved destination for credentials`,
      );
    if (fields.service) url.searchParams.set("service", fields.service);
    url.searchParams.set("scope", fields.scope ?? `repository:${this.name}:pull,push`);
    const response = await this.fetch(url.href, {
      headers: this.credentials ? { authorization: `Basic ${this.credentials}` } : {},
      redirect: "manual",
    });
    if (response.status !== 200) throw new Error(`${this.image}: no registry token (HTTP ${response.status})`);
    const json = await response.json();
    this.bearer = json.token ?? json.access_token;
  }

  /** The manifest at REFERENCE: {raw, mediaType, digest}, or null when there is none. */
  async manifest(reference) {
    try {
      const response = await this.request("GET", `/manifests/${reference}`, { headers: { accept: ACCEPT } });
      const raw = Buffer.from(await response.arrayBuffer());
      return { raw, mediaType: response.headers.get("content-type")?.split(";")[0], digest: sha256(raw) };
    } catch (error) {
      if (error.status === 404) return null;
      throw error;
    }
  }

  async blob(digest) {
    const response = await this.request("GET", `/blobs/${digest}`, { blob: true });
    const data = Buffer.from(await response.arrayBuffer());
    if (sha256(data) !== digest) throw new Error(`blob ${digest} does not match its digest`);
    return data;
  }

  async hasBlob(digest) {
    const response = await this.request("HEAD", `/blobs/${digest}`, { ok: [200, 404], blob: true });
    return response.status === 200;
  }

  async putBlob(digest, data) {
    if (await this.hasBlob(digest)) return;
    const start = await this.request("POST", "/blobs/uploads/", { ok: [202] });
    // Each Location is checked against the approved origins before the token is sent to it.
    const location = this.location(start.headers.get("location"), start.url || this.base);
    const patched = await this.request("PATCH", location.href, {
      headers: { "content-type": "application/octet-stream" },
      body: data,
      ok: [202],
    });
    const done = patched.headers.get("location") ? this.location(patched.headers.get("location"), location) : location;
    done.searchParams.set("digest", digest);
    await this.request("PUT", done.href, { ok: [201] });
  }

  /** PUT RAW at REFERENCE; BEFOREWRITE runs immediately before every PUT sent (see request). */
  async putManifest(reference, raw, mediaType, { beforeWrite } = {}) {
    const response = await this.request("PUT", `/manifests/${reference}`, {
      headers: { "content-type": mediaType },
      body: raw,
      ok: [201],
      beforeSend: beforeWrite,
    });
    const said = response.headers.get("docker-content-digest");
    if (said && said !== sha256(raw)) throw new Error(`the registry stored ${said}, not ${sha256(raw)}`);
    return sha256(raw);
  }

  /** Push the one image of an OCI archive by digest. */
  async pushArchive(bytes) {
    const image = imageFromArchive(bytes);
    for (const [digest, data] of image.blobs) await this.putBlob(digest, data);
    await this.putManifest(image.digest, image.raw, image.mediaType);
    const config = JSON.parse(image.blobs.get(image.manifest.config.digest).toString("utf8"));
    return { digest: image.digest, platform: platformOf(config) };
  }

  /** Push the index of MANIFESTS (digests in this repository) by digest. */
  async pushIndex(digests) {
    const entries = [];
    for (const digest of digests) {
      const found = await this.manifest(digest);
      if (!found) throw new Error(`${this.image}@${digest} does not exist`);
      if (![MEDIA.manifest, MEDIA.dockerManifest].includes(found.mediaType))
        throw new Error(`${digest} is ${found.mediaType}, not an image manifest`);
      const manifest = JSON.parse(found.raw.toString("utf8"));
      const config = JSON.parse((await this.blob(manifest.config.digest)).toString("utf8"));
      entries.push({ descriptor: { mediaType: found.mediaType, digest, size: found.raw.length }, config });
    }
    const raw = buildIndex(entries);
    await this.putManifest(sha256(raw), raw, MEDIA.index);
    return { digest: sha256(raw), raw };
  }

  /**
   * Point TAG at DIGEST. Unless FLOATING, an existing TAG at other bytes is refused, never moved
   * by this client; check, PUT and read-back are separate requests, so this holds for callers
   * that serialize their writes, not against every writer (see the file's comment).
   *
   * BEFOREWRITE (optional, async) is the caller's last authorization check. It runs at the write
   * boundary: after this method's preparatory reads (the target and the tag's current manifest),
   * immediately before the PUT, and again before any resend of that PUT (a redirect, or a retry
   * with a fresh token after a 401). When it throws, no PUT is sent from then on.
   */
  async tag(digest, tag, { floating = false, beforeWrite } = {}) {
    if (!/^[A-Za-z0-9_][A-Za-z0-9._-]{0,127}$/.test(tag)) throw new Error(`not a tag: ${tag}`);
    const target = await this.manifest(digest);
    if (!target) throw new Error(`${this.image}@${digest} does not exist`);
    const current = await this.manifest(tag);
    if (current?.digest === digest) return { digest, moved: false };
    if (current && !floating)
      throw new Error(`${this.image}:${tag} already names ${current.digest}; this client never moves a version tag`);
    await this.putManifest(tag, target.raw, target.mediaType, { beforeWrite });
    const after = await this.manifest(tag);
    if (after?.digest !== digest) throw new Error(`${this.image}:${tag} reads back as ${after?.digest}, not ${digest}`);
    return { digest, moved: Boolean(current), from: current?.digest };
  }
}

/** linux/amd64 (or linux/arm64/v8) from an image config. */
export function platformOf(config) {
  return [config.os, config.architecture, config.variant].filter(Boolean).join("/");
}

/** The index bytes for ENTRIES ({descriptor, config}), in a fixed order and key order. */
export function buildIndex(entries) {
  const sorted = [...entries].sort((a, b) => platformOf(a.config).localeCompare(platformOf(b.config)));
  const platforms = sorted.map((e) => platformOf(e.config));
  if (new Set(platforms).size !== platforms.length) throw new Error(`two images for one platform: ${platforms}`);
  const labels = sorted[0]?.config.config?.Labels ?? {};
  const annotations = {};
  for (const key of ANNOTATIONS) if (labels[key]) annotations[key] = labels[key];
  for (const { config } of sorted.slice(1))
    for (const key of ["org.opencontainers.image.version", "org.opencontainers.image.revision"])
      if ((config.config?.Labels ?? {})[key] !== labels[key])
        throw new Error(`the images disagree on ${key}: ${labels[key]} and ${config.config?.Labels?.[key]}`);
  const index = {
    schemaVersion: 2,
    mediaType: MEDIA.index,
    manifests: sorted.map(({ descriptor, config }) => ({
      mediaType: descriptor.mediaType,
      digest: descriptor.digest,
      size: descriptor.size,
      platform: {
        architecture: config.architecture,
        os: config.os,
        ...(config.variant ? { variant: config.variant } : {}),
      },
    })),
    ...(Object.keys(annotations).length ? { annotations } : {}),
  };
  return Buffer.from(JSON.stringify(index));
}

async function main() {
  const [command, ...rest] = process.argv.slice(2);
  const { values, positionals } = parseArgs({
    args: rest,
    allowPositionals: true,
    options: {
      image: { type: "string" },
      manifest: { type: "string", multiple: true },
      digest: { type: "string" },
      tag: { type: "string" },
      floating: { type: "boolean", default: false },
    },
  });
  const registry = new Registry(values.image);
  const print = (fields) =>
    process.stdout.write(
      Object.entries(fields)
        .map(([k, v]) => `${k}=${v}\n`)
        .join(""),
    );
  if (command === "push-archive" && positionals.length === 1) {
    print(await registry.pushArchive(readFileSync(positionals[0])));
  } else if (command === "index" && values.manifest?.length) {
    print({ digest: (await registry.pushIndex(values.manifest)).digest });
  } else if (command === "tag" && values.digest && values.tag) {
    const result = await registry.tag(values.digest, values.tag, { floating: values.floating });
    print({ digest: result.digest, moved: result.moved, ...(result.from ? { from: result.from } : {}) });
  } else if (command === "resolve" && values.tag) {
    const found = await registry.manifest(values.tag);
    if (found) print({ digest: found.digest });
  } else {
    process.stderr.write(
      "usage: registry.mjs push-archive|index|tag|resolve --image REPO … (see the file's comment)\n",
    );
    process.exit(2);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href)
  main().catch((error) => {
    process.stderr.write(`registry: ${error instanceof Error ? error.message : String(error)}\n`);
    process.exit(1);
  });
