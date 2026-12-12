// tools/docker/registry.mjs (#1865, #1866) against a small in-memory OCI registry with the
// Docker token flow, behind an injected fake transport: an OCI archive is pushed by digest, the
// index of two architectures has the same bytes whatever order they come in, a version tag is
// never moved by the client, a floating one is, and credentials go only to approved HTTPS
// origins (token realm, upload locations, redirects), never to any other destination.
import { createHash } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { buildIndex, CREDENTIAL_ORIGINS, imageFromArchive, MEDIA, readTar, Registry } from "../docker/registry.mjs";
import { move } from "../docker/floating-tags.mjs";

const sha = (data) => `sha256:${createHash("sha256").update(data).digest("hex")}`;

/** A ustar archive of FILES (name -> Buffer|string). */
function tar(files) {
  const blocks = [];
  for (const [name, content] of Object.entries(files)) {
    const data = Buffer.from(content);
    const header = Buffer.alloc(512);
    header.write(name, 0, 100);
    header.write("0000644\0", 100);
    header.write("0000000\0", 108);
    header.write("0000000\0", 116);
    header.write(`${data.length.toString(8).padStart(11, "0")}\0`, 124);
    header.write("00000000000\0", 136);
    header.write("        ", 148);
    header.write("0", 156);
    header.write("ustar\0", 257);
    header.write("00", 263);
    let sum = 0;
    for (const b of header) sum += b;
    header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148);
    blocks.push(header, data, Buffer.alloc((512 - (data.length % 512)) % 512));
  }
  blocks.push(Buffer.alloc(1024));
  return Buffer.concat(blocks);
}

/** An OCI archive with one image for ARCH, as buildx's oci exporter writes it. */
function archive(arch, { version = "1.2.3", nested = false } = {}) {
  const config = Buffer.from(
    JSON.stringify({
      architecture: arch,
      os: "linux",
      config: {
        Labels: {
          "org.opencontainers.image.version": version,
          "org.opencontainers.image.revision": "c".repeat(40),
          "org.opencontainers.image.source": "https://github.com/o/r",
        },
      },
    }),
  );
  const layer = Buffer.from(`layer for ${arch}`);
  const manifest = Buffer.from(
    JSON.stringify({
      schemaVersion: 2,
      mediaType: MEDIA.manifest,
      config: { mediaType: "application/vnd.oci.image.config.v1+json", digest: sha(config), size: config.length },
      layers: [{ mediaType: "application/vnd.oci.image.layer.v1.tar+gzip", digest: sha(layer), size: layer.length }],
    }),
  );
  const blobs = { [sha(config)]: config, [sha(layer)]: layer, [sha(manifest)]: manifest };
  let top = {
    schemaVersion: 2,
    manifests: [{ mediaType: MEDIA.manifest, digest: sha(manifest), size: manifest.length }],
  };
  if (nested) {
    const inner = Buffer.from(JSON.stringify(top));
    blobs[sha(inner)] = inner;
    top = { schemaVersion: 2, manifests: [{ mediaType: MEDIA.index, digest: sha(inner), size: inner.length }] };
  }
  const files = { "oci-layout": '{"imageLayoutVersion":"1.0.0"}', "index.json": JSON.stringify(top) };
  for (const [digest, data] of Object.entries(blobs)) files[`blobs/${digest.replace(":", "/")}`] = data;
  return { bytes: tar(files), digest: sha(manifest) };
}

// The registry: blobs and manifests in memory, behind an injected fake transport (no network)
// at https://registry.test. Every /v2 request needs a bearer token, which the token endpoint
// gives only for the right basic credentials (push) or anyone (pull). Every request is logged
// with the credential it carried, so a test can prove where credentials went.
const ORIGIN = "https://registry.test";
const ORIGINS = { "registry.test": [ORIGIN] };
const store = { blobs: new Map(), manifests: new Map(), tags: new Map(), puts: [], log: [] };
/** Overrides by "METHOD path" -> (request) => Response|undefined, for one test at a time. */
let hooks = {};

async function handle(req) {
  const { method, url, body } = req;
  const auth = req.headers.authorization;
  const reply = (status, headers = {}, data = undefined) =>
    new Response(method === "HEAD" ? null : data, { status, headers });
  const hook = hooks[`${method} ${url.pathname}`] ?? hooks[url.origin];
  const hooked = hook?.(req);
  if (hooked) return hooked;
  if (url.origin !== ORIGIN) return reply(404);
  if (url.pathname === "/token") {
    const push = auth === `Basic ${Buffer.from("bot:secret").toString("base64")}`;
    return reply(
      200,
      { "content-type": "application/json" },
      JSON.stringify({ token: push ? "push-token" : "pull-token" }),
    );
  }
  if (!auth?.startsWith("Bearer "))
    return reply(401, {
      "www-authenticate": `Bearer realm="${ORIGIN}/token",service="test",scope="repository:o/image:pull"`,
    });
  if (method !== "GET" && method !== "HEAD" && auth !== "Bearer push-token") return reply(403, {}, "denied");
  let m;
  if ((m = /^\/v2\/o\/image\/blobs\/(sha256:[0-9a-f]+)$/.exec(url.pathname))) {
    const data = store.blobs.get(m[1]);
    return reply(data ? 200 : 404, {}, data);
  }
  if (url.pathname === "/v2/o/image/blobs/uploads/" && method === "POST")
    return reply(202, { location: "/v2/o/image/blobs/uploads/u1?_state=a" });
  if (url.pathname === "/v2/o/image/blobs/uploads/u1" && method === "PATCH") {
    store.pending = body;
    return reply(202, { location: "/v2/o/image/blobs/uploads/u1?_state=b" });
  }
  if (url.pathname === "/v2/o/image/blobs/uploads/u1" && method === "PUT") {
    const digest = url.searchParams.get("digest");
    if (sha(store.pending) !== digest) return reply(400, {}, "digest mismatch");
    store.blobs.set(digest, store.pending);
    return reply(201);
  }
  if ((m = /^\/v2\/o\/image\/manifests\/(.+)$/.exec(url.pathname))) {
    const ref = decodeURIComponent(m[1]);
    if (method === "PUT") {
      const digest = sha(body);
      if (ref.startsWith("sha256:") && ref !== digest) return reply(400, {}, "digest mismatch");
      store.manifests.set(digest, { body, type: req.headers["content-type"] });
      if (!ref.startsWith("sha256:")) store.tags.set(ref, digest);
      store.puts.push(ref);
      return reply(201, { "docker-content-digest": digest });
    }
    const digest = ref.startsWith("sha256:") ? ref : store.tags.get(ref);
    const found = store.manifests.get(digest);
    if (!found) return reply(404);
    return reply(200, { "content-type": found.type, "docker-content-digest": digest }, found.body);
  }
  return reply(404);
}

/** The fake transport: fetch(url, init) against handle(), logging every request. */
async function transport(input, init = {}) {
  const url = new URL(input);
  const headers = Object.fromEntries(Object.entries(init.headers ?? {}).map(([k, v]) => [k.toLowerCase(), v]));
  const body = init.body === undefined ? Buffer.alloc(0) : Buffer.from(init.body);
  store.log.push({
    method: init.method ?? "GET",
    url: url.href,
    authorization: headers.authorization,
    redirect: init.redirect,
  });
  return handle({ method: init.method ?? "GET", url, headers, body });
}

beforeEach(() => {
  hooks = {};
  store.log = [];
});

const registry = (creds = { user: "bot", token: "secret" }) =>
  new Registry("registry.test/o/image", { ...creds, fetch: transport, origins: ORIGINS });

describe("OCI archives", () => {
  it("reads the one image of an archive, nested index or not", () => {
    for (const nested of [false, true]) {
      const { bytes, digest } = archive("amd64", { nested });
      const image = imageFromArchive(bytes);
      expect(image.digest).toBe(digest);
      expect(image.blobs.size).toBe(2);
    }
    expect([...readTar(archive("arm64").bytes).keys()]).toContain("index.json");
  });

  it("refuses an archive whose blob does not match its digest", () => {
    const { bytes } = archive("amd64");
    const tampered = Buffer.from(bytes.toString("latin1").replace("layer for amd64", "layer for AMD64"), "latin1");
    expect(() => imageFromArchive(tampered)).toThrow(/does not match its digest/);
  });
});

describe("the registry client", () => {
  const amd = archive("amd64");
  const arm = archive("arm64");

  it("pushes each architecture by digest, with no tag", async () => {
    const r = registry();
    expect(await r.pushArchive(amd.bytes)).toEqual({ digest: amd.digest, platform: "linux/amd64" });
    expect(await r.pushArchive(arm.bytes)).toEqual({ digest: arm.digest, platform: "linux/arm64" });
    expect(store.tags.size).toBe(0);
    // Again: nothing new is uploaded, the digest is the same.
    const blobs = store.blobs.size;
    expect((await r.pushArchive(amd.bytes)).digest).toBe(amd.digest);
    expect(store.blobs.size).toBe(blobs);
  });

  it("refuses to push without push credentials", async () => {
    await expect(registry({}).pushArchive(archive("amd64", { version: "9.9.9" }).bytes)).rejects.toThrow(/HTTP 403/);
  });

  it("makes the same index whatever order the architectures come in", async () => {
    const first = await registry().pushIndex([amd.digest, arm.digest]);
    const second = await registry().pushIndex([arm.digest, amd.digest]);
    expect(second.digest).toBe(first.digest);
    const index = JSON.parse(first.raw.toString("utf8"));
    expect(index.mediaType).toBe(MEDIA.index);
    expect(index.manifests.map((m) => `${m.platform.os}/${m.platform.architecture}`)).toEqual([
      "linux/amd64",
      "linux/arm64",
    ]);
    expect(index.annotations["org.opencontainers.image.version"]).toBe("1.2.3");
    expect(store.tags.size).toBe(0);
  });

  it("refuses an index of images of different versions or the same platform", () => {
    const config = (arch, version) => ({
      architecture: arch,
      os: "linux",
      config: { Labels: { "org.opencontainers.image.version": version } },
    });
    const d = { mediaType: MEDIA.manifest, digest: "sha256:0", size: 1 };
    expect(() =>
      buildIndex([
        { descriptor: d, config: config("amd64", "1") },
        { descriptor: d, config: config("arm64", "2") },
      ]),
    ).toThrow(/disagree/);
    expect(() =>
      buildIndex([
        { descriptor: d, config: config("amd64", "1") },
        { descriptor: d, config: config("amd64", "1") },
      ]),
    ).toThrow(/two images for one platform/);
  });

  it("never moves a version tag, and moves a floating one", async () => {
    const r = registry();
    const { digest } = await r.pushIndex([amd.digest, arm.digest]);
    expect(await r.tag(digest, "1.2.3")).toEqual({ digest, moved: false, from: undefined });
    expect(await r.tag(digest, "1.2.3")).toEqual({ digest, moved: false });
    await expect(r.tag(amd.digest, "1.2.3")).rejects.toThrow(/never moves a version tag/);
    expect(store.tags.get("1.2.3")).toBe(digest);
    await r.tag(amd.digest, "latest", { floating: true });
    expect(await r.tag(digest, "latest", { floating: true })).toMatchObject({ moved: true, from: amd.digest });
    expect((await r.manifest("latest")).digest).toBe(digest);
    expect(await r.manifest("2.0.0")).toBeNull();
  });

  it("refuses to tag what is not there", async () => {
    await expect(registry().tag(`sha256:${"0".repeat(64)}`, "x")).rejects.toThrow(/does not exist/);
  });
});

describe("credentials go only to approved destinations", () => {
  const EVIL = "https://evil.test";
  const credentialed = () => store.log.filter((r) => r.authorization);
  const sentTo = (origin) => store.log.filter((r) => new URL(r.url).origin === origin);
  const withBearer = (respond) => (req) =>
    req.headers.authorization?.startsWith("Bearer ") ? respond(req) : undefined;

  afterEach(() => {
    // Whatever a test did: no request outside the approved origin carried a credential, and
    // no request let the transport follow a redirect on its own.
    for (const r of credentialed()) expect(new URL(r.url).origin, r.url).toBe(ORIGIN);
    for (const r of store.log) expect(r.redirect, r.url).toBe("manual");
  });

  it("has a narrow default policy, HTTPS only, and refuses an unlisted or plain-HTTP registry", () => {
    expect(CREDENTIAL_ORIGINS).toEqual({ "ghcr.io": ["https://ghcr.io"] });
    expect(new Registry("ghcr.io/o/image", { fetch: transport }).base).toBe("https://ghcr.io");
    expect(() => new Registry("localhost:5000/o/image", { fetch: transport })).toThrow(
      /no configured credential-bearing origin/,
    );
    expect(() => new Registry("evil.test/o/image", { fetch: transport, origins: ORIGINS })).toThrow(/no configured/);
    expect(
      () =>
        new Registry("registry.test/o/image", {
          fetch: transport,
          origins: { "registry.test": ["http://registry.test"] },
        }),
    ).toThrow(/must be an HTTPS origin/);
    expect(() => registry().destination("http://registry.test/v2/o/image/tags/list")).toThrow(
      /not an approved destination/,
    );
  });

  it("sends no credential to a token realm outside the policy, or over plain HTTP", async () => {
    for (const realm of [`${EVIL}/token`, "http://registry.test/token", "https://user@registry.test/token"]) {
      store.log = [];
      hooks = {
        "GET /v2/o/image/manifests/1.0.0": (req) =>
          req.headers.authorization
            ? undefined
            : new Response(null, { status: 401, headers: { "www-authenticate": `Bearer realm="${realm}"` } }),
      };
      await expect(registry().manifest("1.0.0")).rejects.toThrow(/refusing the token realm/);
      expect(sentTo(EVIL)).toEqual([]);
      expect(store.log.some((r) => r.authorization?.startsWith("Basic "))).toBe(false);
    }
  });

  it("sends nothing to an absolute upload location outside the policy", async () => {
    for (const where of [
      `${EVIL}/v2/o/image/blobs/uploads/u1?_state=a`,
      "http://registry.test/v2/o/image/blobs/uploads/u1",
    ]) {
      store.log = [];
      hooks = {
        "POST /v2/o/image/blobs/uploads/": withBearer(
          () => new Response(null, { status: 202, headers: { location: where } }),
        ),
      };
      await expect(registry().pushArchive(archive("amd64", { version: "7.0.0" }).bytes)).rejects.toThrow(
        /refusing an upload location|not an approved destination/,
      );
      expect(sentTo(EVIL)).toEqual([]);
      expect(store.log.some((r) => r.url.startsWith("http:"))).toBe(false);
    }
  });

  it("checks the PATCH's next location too, and accepts an absolute one at the approved origin", async () => {
    hooks = {
      "PATCH /v2/o/image/blobs/uploads/u1": withBearer(
        () =>
          new Response(null, { status: 202, headers: { location: `${EVIL}/v2/o/image/blobs/uploads/u1?_state=b` } }),
      ),
    };
    await expect(registry().pushArchive(archive("amd64", { version: "7.1.0" }).bytes)).rejects.toThrow(
      /upload location/,
    );
    expect(sentTo(EVIL)).toEqual([]);

    hooks = {
      "POST /v2/o/image/blobs/uploads/": withBearer(
        () =>
          new Response(null, { status: 202, headers: { location: `${ORIGIN}/v2/o/image/blobs/uploads/u1?_state=a` } }),
      ),
    };
    const image = archive("amd64", { version: "7.2.0" });
    expect((await registry().pushArchive(image.bytes)).digest).toBe(image.digest);
  });

  it("refuses a redirect to an unapproved destination on a manifest or an upload, and follows one within the origin", async () => {
    hooks = {
      "GET /v2/o/image/manifests/moved": withBearer(
        () => new Response(null, { status: 307, headers: { location: `${EVIL}/m` } }),
      ),
    };
    await expect(registry().manifest("moved")).rejects.toThrow(/refusing a redirect to https:\/\/evil\.test/);
    expect(sentTo(EVIL)).toEqual([]);

    hooks = {
      "POST /v2/o/image/blobs/uploads/": withBearer(
        () => new Response(null, { status: 307, headers: { location: `${EVIL}/u` } }),
      ),
    };
    await expect(registry().pushArchive(archive("amd64", { version: "7.3.0" }).bytes)).rejects.toThrow(
      /refusing a redirect/,
    );
    expect(sentTo(EVIL)).toEqual([]);

    hooks = {};
    const { digest } = await registry().pushArchive(archive("amd64", { version: "7.4.0" }).bytes);
    hooks = {
      "GET /v2/o/image/manifests/alias": withBearer(
        () => new Response(null, { status: 308, headers: { location: `/v2/o/image/manifests/${digest}` } }),
      ),
    };
    expect((await registry().manifest("alias")).digest).toBe(digest);
    const followed = store.log.filter((r) => r.url.endsWith(`/manifests/${digest}`));
    expect(followed.at(-1).authorization).toMatch(/^Bearer /);
  });

  it("follows a blob read's redirect to storage over HTTPS with no credential, and never over HTTP", async () => {
    const STORAGE = "https://storage.test";
    const data = Buffer.from("a blob that lives in storage");
    hooks = {
      [`GET /v2/o/image/blobs/${sha(data)}`]: withBearer(
        () => new Response(null, { status: 307, headers: { location: `${STORAGE}/b?sig=1` } }),
      ),
      // The storage answers only an anonymous request, and sends one more hop back to the
      // registry's origin: once off the approved origin, the client stays credential-free.
      [STORAGE]: (req) =>
        req.headers.authorization
          ? new Response("credential leaked", { status: 400 })
          : new Response(null, { status: 302, headers: { location: `${ORIGIN}/storage-copy` } }),
      "GET /storage-copy": (req) =>
        req.headers.authorization ? new Response("credential leaked", { status: 400 }) : new Response(data),
    };
    expect(await registry().blob(sha(data))).toEqual(data);
    expect(sentTo(STORAGE).map((r) => r.authorization)).toEqual([undefined]);
    expect(store.log.find((r) => r.url.endsWith("/storage-copy")).authorization).toBeUndefined();

    hooks[`GET /v2/o/image/blobs/${sha(data)}`] = withBearer(
      () => new Response(null, { status: 307, headers: { location: "http://storage.test/b" } }),
    );
    await expect(registry().blob(sha(data))).rejects.toThrow(/refusing a redirect/);
    expect(store.log.some((r) => r.url.startsWith("http:"))).toBe(false);
  });
});

// #1866: the floating tags' last authorization check runs at the write boundary, inside
// Registry.tag after its preparatory reads and before every PUT it sends, a retry included.
// The real client against the fake registry, with a fake feed whose ring state the registry
// side can change mid-move.
describe("the floating tags' ring check sits at the registry write boundary", () => {
  const offering = (version, extra = {}) => ({
    format: 1,
    rings: {},
    server: { internal: { version }, stable: { version }, ...extra },
  });
  /** A feed whose rings.json is STATE.current at each read, counting the reads. */
  const fakeFeed = (state) => {
    const feed = { reads: 0, current: state };
    feed.readRings = async () => {
      feed.reads += 1;
      return structuredClone(feed.current);
    };
    return feed;
  };
  /** Indexes for V1 and V2 (one architecture each), with `latest` and X.Y at V1. */
  const setUp = async (v1, v2, line) => {
    const r = registry();
    const index = async (version) =>
      (await r.pushIndex([(await r.pushArchive(archive("amd64", { version }).bytes)).digest])).digest;
    const [old, next] = [await index(v1), await index(v2)];
    await r.tag(old, "latest", { floating: true });
    await r.tag(old, line, { floating: true });
    return { old, next };
  };
  const puts = (from) => store.log.slice(from).filter((r) => r.method === "PUT");

  it("issues no mutating request when authority is withdrawn during a preparatory read", async () => {
    const { old, next } = await setUp("8.0.0", "8.0.1", "8.0");
    const feed = fakeFeed(offering("8.0.1"));
    // move() reads `latest` once to decide; Registry.tag reads it again to prepare the write.
    // The servers are stopped while that second read is in flight.
    let reads = 0;
    hooks = {
      "GET /v2/o/image/manifests/latest": () => {
        reads += 1;
        if (reads === 2) feed.current = { ...offering("8.0.1"), serverStop: true };
        return undefined;
      },
    };
    const from = store.log.length;
    await expect(
      move({ registry: registry(), ring: "stable", version: "8.0.1", digest: next, readRings: feed.readRings }),
    ).rejects.toThrow(/servers are stopped/);
    expect(reads).toBe(2);
    expect(feed.reads).toBe(2); // the start, then the write boundary after the preparatory reads
    expect(puts(from)).toEqual([]);
    expect(store.tags.get("latest")).toBe(old);
    expect(store.tags.get("8.0")).toBe(old);
  });

  it("checks again before a PUT retried with a fresh token, and sends no retry once authority is gone", async () => {
    const { old, next } = await setUp("8.1.0", "8.1.1", "8.1");
    const feed = fakeFeed(offering("8.1.1"));
    // The first PUT of `latest` is answered 401 (nothing written); the ring moves on meanwhile.
    let answered = false;
    hooks = {
      "PUT /v2/o/image/manifests/latest": () => {
        if (answered) return undefined;
        answered = true;
        feed.current = offering("8.1.2");
        return new Response(null, {
          status: 401,
          headers: {
            "www-authenticate": `Bearer realm="${ORIGIN}/token",service="test",scope="repository:o/image:push"`,
          },
        });
      },
    };
    const from = store.log.length;
    await expect(
      move({ registry: registry(), ring: "stable", version: "8.1.1", digest: next, readRings: feed.readRings }),
    ).rejects.toThrow(/offers 8.1.2 to everyone, not 8.1.1/);
    expect(feed.reads).toBe(3); // the start, before the PUT, before its retry
    expect(puts(from).map((r) => new URL(r.url).pathname)).toEqual(["/v2/o/image/manifests/latest"]);
    expect(store.tags.get("latest")).toBe(old);

    // With the ring unchanged the retry goes through, after its own check.
    answered = false;
    hooks["PUT /v2/o/image/manifests/latest"] = () => {
      if (answered) return undefined;
      answered = true;
      return new Response(null, {
        status: 401,
        headers: {
          "www-authenticate": `Bearer realm="${ORIGIN}/token",service="test",scope="repository:o/image:push"`,
        },
      });
    };
    const live = fakeFeed(offering("8.1.1"));
    const results = await move({
      registry: registry(),
      ring: "stable",
      version: "8.1.1",
      digest: next,
      readRings: live.readRings,
    });
    expect(results.map((r) => r.action)).toEqual(["move", "move"]);
    expect(live.reads).toBe(4); // the start, `latest` twice (PUT and its retry), `8.1` once
    expect(store.tags.get("latest")).toBe(next);
    expect(store.tags.get("8.1")).toBe(next);
  });
});
