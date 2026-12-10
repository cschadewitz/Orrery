// tools/docker/registry.mjs (#1865, #1866) against a small in-process OCI registry with the
// Docker token flow: an OCI archive is pushed by digest, the index of two architectures has the
// same bytes whatever order they come in, an immutable tag is never moved, a floating one is.
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { buildIndex, imageFromArchive, MEDIA, readTar, Registry } from "../docker/registry.mjs";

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

// The registry: blobs and manifests in memory; every /v2 request needs a bearer token, which
// the token endpoint gives only for the right basic credentials (push) or anyone (pull).
const store = { blobs: new Map(), manifests: new Map(), tags: new Map(), puts: [] };
let server;
let host;
beforeAll(async () => {
  server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    const url = new URL(req.url, `http://${host}`);
    if (url.pathname === "/token") {
      const push = req.headers.authorization === `Basic ${Buffer.from("bot:secret").toString("base64")}`;
      res.writeHead(200, { "content-type": "application/json" });
      return res.end(JSON.stringify({ token: push ? "push-token" : "pull-token" }));
    }
    const auth = req.headers.authorization;
    if (!auth?.startsWith("Bearer ")) {
      res.writeHead(401, {
        "www-authenticate": `Bearer realm="http://${host}/token",service="test",scope="repository:o/image:pull"`,
      });
      return res.end();
    }
    if (req.method !== "GET" && req.method !== "HEAD" && auth !== "Bearer push-token") {
      res.writeHead(403);
      return res.end("denied");
    }
    let m;
    if ((m = /^\/v2\/o\/image\/blobs\/(sha256:[0-9a-f]+)$/.exec(url.pathname))) {
      const data = store.blobs.get(m[1]);
      res.writeHead(data ? 200 : 404);
      return res.end(req.method === "GET" ? data : undefined);
    }
    if (url.pathname === "/v2/o/image/blobs/uploads/" && req.method === "POST") {
      res.writeHead(202, { location: "/v2/o/image/blobs/uploads/u1?_state=a" });
      return res.end();
    }
    if (url.pathname === "/v2/o/image/blobs/uploads/u1" && req.method === "PATCH") {
      store.pending = body;
      res.writeHead(202, { location: "/v2/o/image/blobs/uploads/u1?_state=b" });
      return res.end();
    }
    if (url.pathname === "/v2/o/image/blobs/uploads/u1" && req.method === "PUT") {
      const digest = url.searchParams.get("digest");
      if (sha(store.pending) !== digest) {
        res.writeHead(400);
        return res.end("digest mismatch");
      }
      store.blobs.set(digest, store.pending);
      res.writeHead(201);
      return res.end();
    }
    if ((m = /^\/v2\/o\/image\/manifests\/(.+)$/.exec(url.pathname))) {
      const ref = decodeURIComponent(m[1]);
      if (req.method === "PUT") {
        const digest = sha(body);
        if (ref.startsWith("sha256:") && ref !== digest) {
          res.writeHead(400);
          return res.end("digest mismatch");
        }
        store.manifests.set(digest, { body, type: req.headers["content-type"] });
        if (!ref.startsWith("sha256:")) store.tags.set(ref, digest);
        store.puts.push(ref);
        res.writeHead(201, { "docker-content-digest": digest });
        return res.end();
      }
      const digest = ref.startsWith("sha256:") ? ref : store.tags.get(ref);
      const found = store.manifests.get(digest);
      if (!found) {
        res.writeHead(404);
        return res.end();
      }
      res.writeHead(200, { "content-type": found.type, "docker-content-digest": digest });
      return res.end(found.body);
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  host = `127.0.0.1:${server.address().port}`;
});
afterAll(() => server.close());

const registry = (creds = { user: "bot", token: "secret" }) => new Registry(`${host}/o/image`, creds);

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

  it("never moves an immutable tag, and moves a floating one", async () => {
    const r = registry();
    const { digest } = await r.pushIndex([amd.digest, arm.digest]);
    expect(await r.tag(digest, "1.2.3")).toEqual({ digest, moved: false, from: undefined });
    expect(await r.tag(digest, "1.2.3")).toEqual({ digest, moved: false });
    await expect(r.tag(amd.digest, "1.2.3")).rejects.toThrow(/never moved/);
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
