/**
 * The files of a run on the dashboard (#2547, protocol 2.197): `dashboard.files` and
 * `GET /dashboard/api/files/<file>` over real sockets, on every listener. Who gets the bytes, what a
 * file is allowed to be in a browser, ranges, what ends a download that is under way, and that with
 * either flag off neither the method nor the address exists. Synthetic values only. That a browser
 * runs nothing of an HTML or SVG file is in `packages/dashboard/test/browser/files.spec.ts`.
 */
import { randomBytes } from "node:crypto";
import { chmod, mkdtemp, rm } from "node:fs/promises";
import { request as httpRequest, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import { request as httpsRequest } from "node:https";
import { Server, type Socket } from "node:net";
import { tmpdir, type NetworkInterfaceInfo } from "node:os";
import { join } from "node:path";
import { Server as TlsServer } from "node:tls";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { newId, sha256, type Artifact } from "@orrery/core";
import {
  DASHBOARD_FILES_PATH,
  FILE_PIECE_MAX_BYTES,
  parseDashboardPacket,
  PROJECTION_MAX_PAGE_SIZE,
  PROTOCOL_VERSION,
  type DashboardFile,
  type DashboardFilesFullPacket,
} from "@orrery/protocol";
import { createDaemonIdentity } from "@orrery/daemon";
import { startDryRun } from "@orrery/engine";
import { byteRange, contentDisposition, FILE_CSP, OPEN_FILES_PER_SESSION } from "../src/dashboard/file-route.js";
import { DESCRIBED_MAX_BYTES, fileOfToken, fileToken } from "../src/dashboard/files.js";
import { makeLanCertificate } from "../src/dashboard/lan-certificate.js";
import type { DashboardListener } from "../src/dashboard/options.js";
import { harness, type Harness } from "./security-harness.js";

const linux = process.platform === "linux";
const INGRESS_ORIGIN = "https://daemon.example.ts.net";
const ADDRESS = "192.168.1.20";
const SECRET = "hunter2-synthetic-value";
const PNG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const WEBM = Buffer.from([0x1a, 0x45, 0xdf, 0xa3, 0x87, 0x42, 0x82, 0x84, 0x77, 0x65, 0x62, 0x6d]);
const SHELL = "<!doctype html><title>Orrery dashboard</title>\n";
const assets = {
  get: (path: string) =>
    path === "index.html"
      ? { bytes: Buffer.from(SHELL), contentType: "text/html; charset=utf-8", hash: "y" }
      : undefined,
};
const pair = makeLanCertificate({ addresses: [ADDRESS], names: [] });
const eth0 = { address: ADDRESS, netmask: "255.255.255.0", cidr: `${ADDRESS}/24`, family: "IPv4", internal: false };
const platform = {
  networkInterfaces: () => ({ eth0: [{ ...eth0, mac: "02:00:00:00:00:01" } as NetworkInterfaceInfo] }),
  listen: (server: any, _host: string, port: number, ready: () => void) => server.listen(port, "127.0.0.1", ready),
};

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  bytes: Buffer;
  /** The whole body arrived; `false` when the daemon cut the connection. */
  whole: boolean;
}
type Headers = Record<string, string | undefined>;

let dir: string;
let h: Harness;

/** A daemon with its dashboard on every listener, under the given flags. */
async function started(experimental: string, incubating: string): Promise<Harness> {
  vi.stubEnv("ORRERY_EXPERIMENTAL", experimental);
  vi.stubEnv("ORRERY_INCUBATING", incubating);
  try {
    return await harness({ revalidateMs: 50 }, undefined, {
      identity: createDaemonIdentity("25472547-2547-4547-8547-254725472547"),
      ...(experimental
        ? {
            dashboard: {
              assets,
              listeners: linux ? ["main", "tailnet-ingress", "lan"] : ["main", "lan"],
              ingressOrigin: INGRESS_ORIGIN,
              lan: { address: ADDRESS, port: 0, tls: pair, platform },
            },
            ...(linux ? { tailnetIngress: { socketPath: join(dir, `${randomBytes(4).toString("hex")}.sock`) } } : {}),
          }
        : {}),
    });
  } finally {
    vi.unstubAllEnvs();
  }
}

/** What a browser on `listener` sends by itself with a request the page makes. */
function browser(listener: DashboardListener, daemon = h): Record<string, string> {
  const own =
    listener === "tailnet-ingress"
      ? {
          "x-forwarded-proto": "https",
          "x-forwarded-host": new URL(INGRESS_ORIGIN).host,
          "x-forwarded-for": "100.64.0.7",
        }
      : listener === "lan"
        ? { host: new URL(daemon.daemon.dashboardLan!.url).host }
        : {};
  return { ...own, "sec-fetch-site": "same-origin" };
}
const originOf = (listener: DashboardListener, daemon = h): string =>
  listener === "tailnet-ingress"
    ? INGRESS_ORIGIN
    : listener === "lan"
      ? new URL(daemon.daemon.dashboardLan!.url).origin
      : daemon.daemon.url;

function open(
  path: string,
  init: { listener?: DashboardListener; method?: string; headers?: Headers; body?: string; daemon?: Harness },
  done: (res: IncomingMessage) => void,
) {
  const { listener = "main", method = "GET", daemon = h } = init;
  const headers = Object.fromEntries(
    Object.entries({ ...browser(listener, daemon), ...init.headers }).filter(([, value]) => value !== undefined),
  ) as Record<string, string>;
  const common = { path, method, headers, agent: false } as const;
  const { hostname, port } = new URL(daemon.daemon.url);
  const req =
    listener === "main"
      ? httpRequest({ ...common, host: hostname, port }, done)
      : listener === "tailnet-ingress"
        ? httpRequest({ ...common, socketPath: daemon.daemon.ingressSocket! }, done)
        : httpsRequest(
            {
              ...common,
              host: "127.0.0.1",
              port: new URL(daemon.daemon.dashboardLan!.url).port,
              ca: pair.cert,
              checkServerIdentity: () => undefined,
            },
            done,
          );
  req.end(init.body);
  return req;
}

const send = (path: string, init: Parameters<typeof open>[1] = {}): Promise<Reply> =>
  new Promise((resolve, reject) => {
    const req = open(path, init, (res) => {
      const chunks: Buffer[] = [];
      const settle = () =>
        resolve({ status: res.statusCode!, headers: res.headers, bytes: Buffer.concat(chunks), whole: res.complete });
      res.on("data", (chunk: Buffer) => chunks.push(chunk));
      res.on("error", () => undefined);
      res.on("close", settle);
    });
    req.on("error", reject);
  });
const jsonOf = (reply: Reply) => JSON.parse(reply.bytes.toString("utf8")) as { ok: boolean; error: any; result: any };

const post = (path: string, body: unknown, init: Parameters<typeof open>[1] = {}) => {
  const { listener = "main", daemon = h } = init;
  return send(path, {
    ...init,
    method: "POST",
    headers: {
      origin: originOf(listener, daemon),
      "x-orrery-dashboard": "1",
      "content-type": "application/json",
      ...init.headers,
    },
    body: JSON.stringify(body),
  });
};
async function signIn(credential: string, init: Parameters<typeof open>[1] = {}): Promise<string> {
  const reply = await post("/dashboard/api/session", { credential }, init);
  expect(reply.status).toBe(200);
  return reply.headers["set-cookie"]![0]!.split(";")[0]!;
}
const rpc = async (cookie: string, method: string, params: unknown = {}, daemon = h) =>
  jsonOf(await post("/dashboard/api/rpc", { kind: "request", id: 1, method, params }, { daemon, headers: { cookie } }));

let count = 0;
/** The id of the artifact `put` made last. */
let lastPut = "";
/** An artifact of alice's run, unless it says otherwise; each newer than the one before. */
async function put(name: string, body: string | Uint8Array, more: Partial<Artifact> = {}): Promise<string> {
  const id = newId("art");
  lastPut = id;
  await h.stores.artifacts.put(
    {
      id,
      kind: "generic",
      name,
      mediaType: "text/plain",
      contentHash: sha256(body),
      size: Buffer.byteLength(body),
      version: 1,
      producedBy: { runId: h.runs.alice, stepRunId: "s-1", agentId: "claude" },
      parents: [],
      data: {},
      createdAt: new Date(Date.UTC(2026, 0, 1) + ++count * 1000).toISOString(),
      ...more,
    },
    body,
  );
  return fileToken({ kind: "artifact", artifactId: id })!;
}
/** A picture an agent of `runId` returned. */
async function returned(runId: string, bytes: Uint8Array, name?: string): Promise<string> {
  const contentHash = await h.stores.media!.put(bytes);
  const media = {
    id: newId("med"),
    mediaType: "image/png",
    size: bytes.length,
    contentHash,
    ...(name ? { name } : {}),
  };
  await h.append({
    type: "agent.update",
    runId,
    payload: { stepRunId: "s-1", sessionId: "a1", update: { kind: "tool_call_update", media: [media] } },
  });
  return fileToken({ kind: "media", runId, mediaId: media.id })!;
}
const get = (cookie: string, token: string, headers: Headers = {}, more: Parameters<typeof open>[1] = {}) =>
  send(`${DASHBOARD_FILES_PATH}${token}`, { ...more, headers: { cookie, ...headers } });

async function list(cookie: string, runId = h.runs.alice): Promise<DashboardFile[]> {
  const { result } = await rpc(cookie, "dashboard.files", { runId });
  const parsed = parseDashboardPacket(result, "files");
  if (!parsed.ok) throw new Error(JSON.stringify([parsed, result]));
  const part = (parsed.value as DashboardFilesFullPacket).data.files;
  if (part.state !== "ok") throw new Error(JSON.stringify(part));
  return part.value.items;
}

// eslint-disable-next-line @typescript-eslint/unbound-method -- called below with its own `this`
const emit = Server.prototype.emit;
beforeAll(async () => {
  // A peer on the local network listener's subnet, as its transport gate asks (dashboard-security-2016).
  Server.prototype.emit = function (this: Server, event: string | symbol, ...args: unknown[]) {
    if (event === "secureConnection" && this instanceof TlsServer)
      Object.defineProperty(args[0] as Socket, "remoteAddress", { get: () => "192.168.1.33", configurable: true });
    return emit.apply(this, [event, ...args] as never);
  } as typeof emit;
  dir = await mkdtemp(join(tmpdir(), "orrery-dash-2547-"));
  await chmod(dir, 0o700);
  h = await started("daemon-dashboard", "remote-files");
});
afterEach(() => vi.restoreAllMocks());
afterAll(async () => {
  await h.close();
  Server.prototype.emit = emit;
  await rm(dir, { recursive: true, force: true });
});

const LISTENERS: DashboardListener[] = linux ? ["main", "tailnet-ingress", "lan"] : ["main", "lan"];

describe("the bytes of a file", () => {
  it("are sent to a signed-in session on every listener, with the headers that keep them inert", async () => {
    const picture = Buffer.concat([PNG, randomBytes(FILE_PIECE_MAX_BYTES * 2 + 17)]);
    const token = await returned(h.runs.alice, picture, "../shots/plot.png");
    for (const listener of LISTENERS) {
      const cookie = await signIn(h.tokens.viewer, { listener });
      const reply = await get(cookie, token, {}, { listener });
      expect([reply.status, reply.whole, reply.bytes.equals(picture)], listener).toEqual([200, true, true]);
      expect(reply.headers, listener).toMatchObject({
        "content-type": "image/png",
        "content-length": String(picture.length),
        "content-disposition": `inline; filename="plot.png"; filename*=UTF-8''plot.png`,
        "content-security-policy": "default-src 'none'; sandbox",
        "x-content-type-options": "nosniff",
        "cross-origin-resource-policy": "same-origin",
        "x-frame-options": "DENY",
        "cache-control": "private, no-store",
        "accept-ranges": "bytes",
        etag: `"${sha256(picture)}"`,
      });
      expect(Object.keys(reply.headers).filter((name) => name.startsWith("access-control-"))).toEqual([]);
      const head = await get(cookie, token, {}, { listener, method: "HEAD" });
      expect([head.status, head.bytes.length, head.headers["content-length"]], listener).toEqual([
        200,
        0,
        String(picture.length),
      ]);
    }
  });

  it("of HTML, SVG, a script, a PDF and a lie about a type are only ever a download", async () => {
    const cookie = await signIn(h.tokens.viewer);
    const script = "<script>document.title='ran'</script>";
    for (const [name, mediaType, body, suffix] of [
      ["page", "text/html", script, "page.html"],
      ["drawing", "image/svg+xml", `<svg xmlns="http://www.w3.org/2000/svg">${script}</svg>`, "drawing.svg"],
      ["code", "text/javascript", "alert(1)", "code"],
      ["paper", "application/pdf", "%PDF-1.7", "paper.pdf"],
      ["liar", "image/png", script, "liar"],
      ["liar2", "image/png\r\nx-injected: 1", script, "liar2"],
      ["xhtml", "application/xhtml+xml", script, "xhtml"],
    ] as const) {
      const reply = await get(cookie, await put(name, body, { mediaType }));
      expect([reply.status, reply.bytes.toString()], name).toEqual([200, body]);
      expect(reply.headers["content-type"], name).toBe("application/octet-stream");
      expect(reply.headers["content-disposition"], name).toBe(
        `attachment; filename="${suffix}"; filename*=UTF-8''${suffix}`,
      );
      expect(reply.headers["content-security-policy"], name).toBe(FILE_CSP);
      expect(reply.headers["x-content-type-options"], name).toBe("nosniff");
      expect(reply.headers["x-injected"], name).toBeUndefined();
    }
  });

  it("keep a hostile name inside its parameter", async () => {
    const cookie = await signIn(h.tokens.viewer);
    const reply = await get(
      cookie,
      await put(`a"; filename=evil.html\r\nset-cookie: x=1; é 'q'(1)*%41\u202egnp.txt`, "x"),
    );
    const disposition = reply.headers["content-disposition"]!;
    expect(reply.headers["set-cookie"]).toBeUndefined();
    expect(disposition).toMatch(/^attachment; filename="[^"\\%]*"; filename\*=UTF-8''[A-Za-z0-9%._~&+$#^`|-]*$/);
    // The route holds without `files.stat`'s own cleaning of names, too.
    const raw = contentDisposition("attachment", `x"\r\n\\%41;é\ud800'()*!`);
    expect(raw).toBe(
      `attachment; filename="x_____41;__'()*!"; filename*=UTF-8''x%22__%5C%2541%3B%C3%A9_%27%28%29%2A%21`,
    );
  });

  it("have the run's protected values taken out, or are not sent and say why", async () => {
    const text = await put("notes", `before ${SECRET} after`);
    const binary = await put("dump", Buffer.concat([PNG, Buffer.from(SECRET)]), { mediaType: "image/png" });
    await h.stores.execution.addSensitivity(h.runs.alice, { sensitiveNames: [], secrets: [SECRET] });
    const cookie = await signIn(h.tokens.viewer);
    expect((await get(cookie, text)).bytes.toString()).toBe("before [REDACTED] after");
    const refused = await get(cookie, binary);
    expect([refused.status, jsonOf(refused).error]).toEqual([
      409,
      {
        code: "NOT_SUPPORTED",
        message: "this file holds a value its run protects, and is not text that the value could be taken out of",
      },
    ]);
    const rows = await list(cookie);
    const [dump, notes] = [rows.find((row) => row.name.startsWith("dump"))!, rows.find((row) => row.file === text)!];
    expect(notes).toMatchObject({ name: "notes.txt", preview: "text", redacted: true, size: 23 });
    expect(dump).toMatchObject({ omitted: jsonOf(refused).error.message, mediaType: "image/png" });
    expect([dump.file, dump.preview]).toEqual([undefined, undefined]);
    expect(JSON.stringify([rows, refused.headers, jsonOf(refused)])).not.toContain(SECRET);
  });
});

describe("byte ranges", () => {
  it("answer 200, 206 and 416 as asked, across pieces", async () => {
    const body = Buffer.concat([WEBM, randomBytes(FILE_PIECE_MAX_BYTES + 5000)]);
    const token = await put("clip", body, { mediaType: "video/webm" });
    const cookie = await signIn(h.tokens.viewer);
    const etag = `"${sha256(body)}"`;
    const size = body.length;
    for (const [headers, start, end] of [
      [{ range: "bytes=0-0" }, 0, 1],
      [{ range: "bytes=10-19" }, 10, 20],
      [{ range: "bytes=5-" }, 5, size],
      [{ range: "bytes=-7" }, size - 7, size],
      [{ range: `bytes=-${size + 99}` }, 0, size],
      [
        { range: `bytes=${FILE_PIECE_MAX_BYTES - 3}-${FILE_PIECE_MAX_BYTES + 3}` },
        FILE_PIECE_MAX_BYTES - 3,
        FILE_PIECE_MAX_BYTES + 4,
      ],
      [{ range: `bytes=100-${size * 2}`, "if-range": etag }, 100, size],
    ] as const) {
      const reply = await get(cookie, token, headers);
      expect([reply.status, reply.whole, reply.headers["content-range"]], headers.range).toEqual([
        206,
        true,
        `bytes ${start}-${end - 1}/${size}`,
      ]);
      expect(reply.headers["content-length"]).toBe(String(end - start));
      expect(reply.headers["content-type"]).toBe("video/webm");
      expect(reply.bytes.equals(body.subarray(start, end)), headers.range).toBe(true);
    }
    for (const range of [`bytes=${size}-`, "bytes=-0"]) {
      const reply = await get(cookie, token, { range });
      expect([reply.status, reply.headers["content-range"]], range).toEqual([416, `bytes */${size}`]);
    }
    // Not a range this reads, several of them, or one of another version: the whole file.
    for (const headers of [
      { range: "bytes=9-3" },
      { range: "bytes=0-1,5-6" },
      { range: "items=0-1" },
      { range: "bytes=-" },
      { range: "bytes=0-1", "if-range": '"another"' },
      { range: "bytes=0-1", "if-range": "Wed, 21 Oct 2026 07:28:00 GMT" },
    ]) {
      const reply = await get(cookie, token, headers);
      expect([reply.status, reply.bytes.length, reply.headers["content-range"]], headers.range).toEqual([
        200,
        size,
        undefined,
      ]);
    }
  });

  it("of an empty file: the whole of it, and no part", async () => {
    const token = await put("empty", "");
    const cookie = await signIn(h.tokens.viewer);
    const whole = await get(cookie, token);
    expect([whole.status, whole.bytes.length, whole.headers["content-length"]]).toEqual([200, 0, "0"]);
    expect((await get(cookie, token, { range: "bytes=0-" })).status).toBe(416);
    expect(byteRange("bytes=0-", 0)).toBe("unsatisfiable");
  });
});

describe("who is refused", () => {
  let token: string;
  beforeAll(async () => void (token = await returned(h.runs.alice, PNG)));

  it("no cookie, a made-up one and a signed-out one", async () => {
    for (const listener of LISTENERS) {
      const cookie = await signIn(h.tokens.viewer, { listener });
      expect((await get(cookie, token, {}, { listener })).status).toBe(200);
      const none = await get(cookie, token, { cookie: undefined }, { listener });
      expect([none.status, jsonOf(none).error.code], listener).toEqual([401, "AUTH_REQUIRED"]);
      const forged = await get(
        `${cookie.split("=")[0]}=${randomBytes(32).toString("base64url")}`,
        token,
        {},
        { listener },
      );
      expect([forged.status, jsonOf(forged).error.code], listener).toEqual([401, "AUTH_INVALID"]);
      await send("/dashboard/api/session", {
        listener,
        method: "DELETE",
        headers: {
          cookie,
          origin: originOf(listener),
          "x-orrery-dashboard": "1",
          "content-type": "application/json",
        },
      });
      expect((await get(cookie, token, {}, { listener })).status, listener).toBe(401);
    }
    // A credential in the place of a session is none, here as on every dashboard route.
    const bearer = await send(`${DASHBOARD_FILES_PATH}${token}`, {
      headers: { authorization: `Bearer ${h.tokens.owner}` },
    });
    expect(bearer.status).toBe(401);
  });

  it("another run's file as a made-up one, and a session without artifacts.read whatever it asks", async () => {
    const made = [
      fileToken({ kind: "media", runId: h.runs.alice, mediaId: newId("med") })!,
      fileToken({ kind: "media", runId: "run_none", mediaId: newId("med") })!,
      fileToken({ kind: "artifact", artifactId: "art_none" })!,
      "made-up",
      "",
      `${token}/x`,
      `${token}=`,
      "%2e%2e%2fsession",
    ];
    const artifact = await put("alices", "hers");
    const alice = await signIn(h.tokens.alice);
    const bob = await signIn(h.tokens.bob);
    expect([(await get(alice, token)).status, (await get(alice, artifact)).status]).toEqual([200, 200]);
    const answers = [];
    for (const asked of [token, artifact, ...made]) answers.push(await get(bob, asked));
    for (const reply of answers) {
      expect(reply.status).toBe(404);
      expect(reply.bytes.equals(answers[0]!.bytes)).toBe(true);
    }
    expect(jsonOf(answers[0]!).error).toEqual({ code: "ARTIFACT_MISSING", message: "no such file" });

    const narrow = await signIn(h.tokens.runsOnly);
    for (const asked of [token, artifact, made[0]!]) {
      const reply = await get(narrow, asked);
      expect([reply.status, jsonOf(reply).error.code]).toEqual([403, "AUTH_FORBIDDEN"]);
    }
  });

  it("a file of the workspace, and any kind this list does not name", async () => {
    const cookie = await signIn(h.tokens.owner);
    for (const ref of [
      { kind: "workspace", runId: h.runs.alice, path: "README.md" },
      { kind: "artifact", artifactId: "art_none", path: "/etc/hostname" },
      { kind: "host", path: "/etc/hostname" },
      ["artifact"],
      null,
    ]) {
      const asked = Buffer.from(JSON.stringify(ref)).toString("base64url");
      expect(fileOfToken(asked)).toBeUndefined();
      expect((await get(cookie, asked)).status).toBe(404);
    }
    // One address for a file: the same words in another order are not it.
    const { kind, artifactId } = { kind: "artifact", artifactId: "art_1" };
    expect(fileOfToken(Buffer.from(JSON.stringify({ artifactId, kind })).toString("base64url"))).toBeUndefined();
  });

  it("another site, a sibling host and a client that does not say, on every listener", async () => {
    for (const listener of LISTENERS) {
      const cookie = await signIn(h.tokens.viewer, { listener });
      const own = originOf(listener);
      for (const [what, headers] of Object.entries({
        "another site's <img>": {
          "sec-fetch-site": "cross-site",
          "sec-fetch-mode": "no-cors",
          "sec-fetch-dest": "image",
        },
        "a sibling's <video>": {
          "sec-fetch-site": "same-site",
          "sec-fetch-mode": "no-cors",
          "sec-fetch-dest": "video",
        },
        "a link on another site": {
          "sec-fetch-site": "cross-site",
          "sec-fetch-mode": "navigate",
          "sec-fetch-dest": "document",
        },
        "another site's fetch": {
          "sec-fetch-site": "cross-site",
          origin: "https://evil.example",
          "x-orrery-dashboard": "1",
        },
        "another origin that says it is this one": { origin: "https://evil.example" },
        "an opaque origin": { origin: "null" },
        "a client that does not say": { "sec-fetch-site": undefined },
      }) as [string, Headers][]) {
        const reply = await get(cookie, token, headers, { listener });
        expect([reply.status, jsonOf(reply).error.code], `${listener}: ${what}`).toEqual([403, "AUTH_FORBIDDEN"]);
      }
      for (const [what, headers] of Object.entries({
        "the page's <img>": { "sec-fetch-mode": "no-cors", "sec-fetch-dest": "image" },
        "the page's fetch": { origin: own, "x-orrery-dashboard": "1" },
        "an older browser's fetch": { "sec-fetch-site": undefined, "x-orrery-dashboard": "1" },
        "the address, opened by a person": { "sec-fetch-site": "none", "sec-fetch-mode": "navigate" },
      }) as [string, Headers][])
        expect((await get(cookie, token, headers, { listener })).status, `${listener}: ${what}`).toBe(200);
    }
    if (!linux) return;
    const listener = "tailnet-ingress";
    const cookie = await signIn(h.tokens.viewer, { listener });
    expect((await get(cookie, token, { "x-forwarded-host": "other.example.ts.net" }, { listener })).status).toBe(403);
  });

  it("any method but a read, and a session with too many files open", async () => {
    const cookie = await signIn(h.tokens.viewer);
    for (const method of ["POST", "PUT", "DELETE", "OPTIONS"])
      expect((await get(cookie, token, {}, { method })).status, method).toBe(404);
    // Each answer waits for the file's record, so every one of them is open until the test lets go.
    const held = await put("held", PNG);
    const heldId = lastPut;
    const original = h.stores.artifacts.get.bind(h.stores.artifacts);
    let waiting = 0;
    let letGo = () => {};
    const released = new Promise<void>((resolve) => (letGo = resolve));
    const reading = vi.spyOn(h.stores.artifacts, "get").mockImplementation(async (id) => {
      if (id === heldId) {
        waiting += 1;
        await released;
      }
      return original(id);
    });
    try {
      const answers = Array.from({ length: OPEN_FILES_PER_SESSION }, () => get(cookie, held));
      await vi.waitFor(() => expect(waiting).toBe(OPEN_FILES_PER_SESSION));
      const refused = await get(cookie, token);
      expect([refused.status, refused.headers["retry-after"]]).toEqual([429, "1"]);
      expect(jsonOf(refused).error.code).toBe("RATE_LIMITED");
      // Another session of the same credential has its own.
      expect((await get(await signIn(h.tokens.viewer), token)).status).toBe(200);
      letGo();
      for (const answer of await Promise.all(answers)) expect(answer.status).toBe(200);
      expect((await get(cookie, token)).status).toBe(200);
    } finally {
      letGo();
      reading.mockRestore();
    }
  });
});

describe("a download under way", () => {
  const PIECES = 24;
  /** Starts a download that is read a little, then runs `during`, then reads the rest of what comes. */
  async function interrupted(cookie: string, token: string, during: () => Promise<unknown>) {
    const res = await new Promise<IncomingMessage>((resolve) =>
      open(`${DASHBOARD_FILES_PATH}${token}`, { headers: { cookie } }, resolve),
    );
    const ended = new Promise<void>((resolve) => res.once("close", resolve));
    res.on("error", () => undefined);
    let bytes = 0;
    await new Promise<void>((resolve) =>
      res.once("data", (chunk: Buffer) => {
        bytes += chunk.length;
        res.pause();
        resolve();
      }),
    );
    await during();
    res.on("data", (chunk: Buffer) => (bytes += chunk.length));
    res.resume();
    await ended;
    return { status: res.statusCode, bytes, whole: res.complete };
  }
  const LATE = "protected-later-synthetic";
  const large = (end = "") =>
    put("large", Buffer.concat([randomBytes(PIECES * FILE_PIECE_MAX_BYTES - end.length), Buffer.from(end)]), {
      mediaType: "application/zip",
    });

  it("goes on while the session lives, and holds no more than the reader takes", async () => {
    const token = await large();
    const cookie = await signIn(h.tokens.viewer);
    const read = vi.spyOn(h.stores.artifacts, "bytes");
    let before = 0;
    const sizes: number[] = [];
    const original = Buffer.from.bind(Buffer) as (...args: unknown[]) => Buffer<ArrayBuffer>;
    vi.spyOn(Buffer, "from").mockImplementation((...args: unknown[]) => {
      const made = original(...args);
      if (args[1] === "base64" && made.length === FILE_PIECE_MAX_BYTES) sizes.push(made.length);
      return made;
    });
    const done = await interrupted(cookie, token, async () => {
      // Nothing is taken: the daemon stops reading once the socket's own buffers are full.
      await vi.waitFor(async () => {
        const now = sizes.length;
        await new Promise((resolve) => setTimeout(resolve, 100));
        expect(sizes.length).toBe(now);
      });
      before = sizes.length;
    });
    expect(done).toEqual({ status: 200, bytes: PIECES * FILE_PIECE_MAX_BYTES, whole: true });
    expect(before).toBeLessThan(PIECES);
    expect(sizes.length).toBe(PIECES);
    expect(read).toHaveBeenCalledTimes(1);
  });

  it.each([
    [
      "the person signs out",
      (cookie: string) =>
        send("/dashboard/api/session", {
          method: "DELETE",
          headers: { cookie, origin: h.daemon.url, "x-orrery-dashboard": "1", "content-type": "application/json" },
        }),
    ],
    ["the credential is revoked", (_: string, credentialId: string) => h.credentials.revoke(credentialId)],
    [
      "a value in the file is protected",
      () => h.stores.execution.addSensitivity(h.runs.alice, { sensitiveNames: [], secrets: [LATE] }),
    ],
  ] as const)("is cut short when %s", async (_what, act) => {
    const issued = await h.credentials.issue({ principal: "someone", preset: "viewer" });
    const token = await large(LATE);
    const cookie = await signIn(issued.token);
    const cut = await interrupted(cookie, token, () => act(cookie, issued.credential.id));
    expect(cut.status).toBe(200);
    // A connection cut before the promised length: no browser takes it for the file.
    expect(cut.whole).toBe(false);
    expect(cut.bytes).toBeLessThan(PIECES * FILE_PIECE_MAX_BYTES);
  });

  it("is withheld when the credential ends while a piece is being read, whichever read that is", async () => {
    const token = await put("small", "synthetic body");
    const original = h.stores.artifacts.get.bind(h.stores.artifacts);
    let looked = 0;
    let revokeAt = 0;
    let credentialId = "";
    vi.spyOn(h.stores.artifacts, "get").mockImplementation(async (id) => {
      if (++looked === revokeAt) await h.credentials.revoke(credentialId);
      return original(id);
    });
    /** One request by a fresh credential, revoked inside the `at`th look at the file's record. */
    const asked = async (at: number, method = "GET") => {
      const issued = await h.credentials.issue({ principal: "someone", preset: "viewer" });
      const cookie = await signIn(issued.token);
      [looked, revokeAt, credentialId] = [0, at, issued.credential.id];
      return get(cookie, token, {}, { method });
    };
    expect((await asked(0)).status).toBe(200);
    // Describing the file looks at its record, and so does reading its one piece.
    const looks = looked;
    expect(looks).toBeGreaterThanOrEqual(2);
    for (let at = 1; at <= looks; at++) {
      const reply = await asked(at);
      expect([reply.status, jsonOf(reply).error.code], `look ${at}`).toEqual([401, "AUTH_INVALID"]);
      expect(reply.bytes.toString()).not.toContain("synthetic body");
    }
    // An answer without bytes says what the file is, so it is held back the same way.
    const head = await asked(1, "HEAD");
    expect([head.status, head.headers["content-disposition"]]).toEqual([401, undefined]);
  });

  /** From now on the credential is as it was but for `change`: nothing in the daemon is told. */
  function narrowed(credentialId: string, change: { permissions?: string[]; scope?: object }): void {
    // eslint-disable-next-line @typescript-eslint/unbound-method -- only looked at
    const { current } = h.credentials;
    if (vi.isMockFunction(current)) current.mockRestore();
    const real = h.credentials.current.bind(h.credentials);
    vi.spyOn(h.credentials, "current").mockImplementation((id) => {
      const check = real(id);
      if (id !== credentialId || !check.ok) return check;
      const principal = {
        ...check.principal,
        ...(change.permissions ? { permissions: new Set(change.permissions) } : {}),
        ...(change.scope ? { scope: change.scope } : {}),
      };
      return { ...check, principal } as typeof check;
    });
  }
  const NARROWER = [
    ["lost artifacts.read", { permissions: ["runs.read"] }],
    ["lost a permission files do not need", { permissions: ["runs.read", "artifacts.read"] }],
    ["has another scope, this run still in it", { scope: { workflows: ["gated"], runs: "all" } }],
  ] as const;

  it.each(NARROWER)("is cut short when the same credential %s", async (_, change) => {
    const issued = await h.credentials.issue({ principal: "someone", preset: "viewer" });
    const token = await large();
    const cookie = await signIn(issued.token);
    const cut = await interrupted(cookie, token, async () => narrowed(issued.credential.id, change as never));
    expect([cut.status, cut.whole]).toEqual([200, false]);
    expect(cut.bytes).toBeLessThan(PIECES * FILE_PIECE_MAX_BYTES);
  });

  it.each(NARROWER)("is withheld when the same credential %s while it is read", async (_, change) => {
    const token = await put("small", "synthetic body");
    const original = h.stores.artifacts.get.bind(h.stores.artifacts);
    let looked = 0;
    let narrowAt = 0;
    let credentialId = "";
    vi.spyOn(h.stores.artifacts, "get").mockImplementation(async (id) => {
      const found = await original(id);
      if (++looked === narrowAt) narrowed(credentialId, change as never);
      return found;
    });
    const asked = async (at: number, method = "GET", headers: Headers = {}) => {
      const issued = await h.credentials.issue({ principal: "someone", preset: "viewer" });
      const cookie = await signIn(issued.token);
      [looked, narrowAt, credentialId] = [0, at, issued.credential.id];
      return get(cookie, token, headers, { method });
    };
    expect((await asked(0)).status).toBe(200);
    const looks = looked;
    for (let at = 1; at <= looks; at++) {
      const reply = await asked(at);
      expect([reply.status, jsonOf(reply).error.code], `look ${at}`).toEqual([403, "AUTH_FORBIDDEN"]);
    }
    // What the file is, and how long, are held back the same way.
    for (const reply of [await asked(1, "HEAD"), await asked(1, "GET", { range: "bytes=900-" })]) {
      expect(reply.status).toBe(403);
      for (const told of ["content-disposition", "content-range", "etag"]) expect(reply.headers[told]).toBeUndefined();
    }
  });

  it("does not keep its session from going idle", async () => {
    const token = await large();
    const cookie = await signIn(h.tokens.viewer);
    /** The most recently used session, which is the one just made. */
    const mine = async () => {
      const { result } = (await h.rpc(h.tokens.owner, "dashboard.sessions.list")).body;
      return (result as { sessions: { id: string; lastSeenAt: string }[] }).sessions[0]!;
    };
    let during: unknown;
    const done = await interrupted(cookie, token, async () => {
      // Later than the request itself, so that a piece counted as a use would show.
      await new Promise((resolve) => setTimeout(resolve, 20));
      during = await mine();
    });
    expect(done.whole).toBe(true);
    expect(await mine()).toEqual(during);
  });
});

describe("dashboard.files", () => {
  it("lists a run's deliverables and what its agents returned, newest first, each with a working address", async () => {
    const { runId } = (await h.rpc(h.tokens.alice, "runs.start", { workflowId: "gated" })).body.result as {
      runId: string;
    };
    const [step] = Object.values((await h.orchestrator.getState(runId)).steps);
    const by = { runId, stepRunId: step!.id, agentId: "claude" };
    const plan = await put("reports/plan", "# Plan\n", { mediaType: "text/markdown", producedBy: by });
    const drawing = await put("drawing", "<svg/>", { mediaType: "image/svg+xml", producedBy: by, version: 2 });
    const archive = await put("bundle", "PK", { mediaType: "application/zip", producedBy: by });
    const shot = await returned(runId, PNG, "shot.png");
    const cookie = await signIn(h.tokens.alice);
    const rows = await list(cookie, runId);
    const told = new Map(rows.map((row) => [row.file, row]));
    expect(told.get(plan)).toMatchObject({
      name: "plan.md",
      mediaType: "text/markdown",
      size: 7,
      preview: "text",
      version: 1,
    });
    // An SVG is text to read, never a picture: a picture would have to be served as one.
    expect(told.get(drawing)).toMatchObject({ name: "drawing.svg", preview: "text", version: 2 });
    expect(told.get(archive)!.preview).toBeUndefined();
    expect(told.get(shot)).toMatchObject({
      name: "shot.png",
      mediaType: "image/png",
      size: PNG.length,
      preview: "image",
    });
    expect(told.get(plan)!.step).toEqual({ stepRunId: step!.id, nodeId: step!.nodeId });
    expect(rows.map((row) => Date.parse(row.createdAt))).toEqual(
      rows.map((row) => Date.parse(row.createdAt)).toSorted((a, b) => b - a),
    );
    for (const row of rows) expect((await get(cookie, row.file!)).bytes.length).toBe(row.size);
    // No path and no content, whatever the file holds.
    expect(JSON.stringify(rows)).not.toMatch(/reports|# Plan|contentHash/);
  });

  it("answers another's run, a missing run and a dry run alike, and needs artifacts.read", async () => {
    await put("alices", "hers");
    const bob = await signIn(h.tokens.bob);
    const refusals = [];
    for (const runId of [h.runs.alice, "run_none"]) refusals.push(await rpc(bob, "dashboard.files", { runId }));
    expect(refusals[0]!.error.code).toBe("RUN_NOT_FOUND");
    expect(JSON.stringify(refusals[0]).replaceAll(h.runs.alice, "run_none")).toBe(JSON.stringify(refusals[1]));

    const narrow = await signIn(h.tokens.runsOnly);
    for (const runId of [h.runs.alice, "run_none"])
      expect((await rpc(narrow, "dashboard.files", { runId })).result.data).toEqual({ files: { state: "forbidden" } });
  });

  it("leaves a dry run out of the list, and only there", async () => {
    const dry = await startDryRun(h.orchestrator, {
      definition: h.orchestrator.workflows.get("gated"),
    });
    await dry.done.catch(() => undefined);
    const producedBy = { runId: dry.runId, stepRunId: "s-1", agentId: "claude" };
    const token = await put("dry", "recorded by a dry run", { producedBy });
    const cookie = await signIn(h.tokens.viewer);
    const refused = await rpc(cookie, "dashboard.files", { runId: dry.runId });
    const missing = await rpc(cookie, "dashboard.files", { runId: "run_none" });
    expect(refused.error.code).toBe("RUN_NOT_FOUND");
    expect(JSON.stringify(refused).replaceAll(dry.runId, "run_none")).toBe(JSON.stringify(missing));
    // The address gives what `files.read` gives the same credential, and nobody else.
    expect((await get(cookie, token)).bytes.toString()).toBe("recorded by a dry run");
    expect((await get(await signIn(h.tokens.bob), token)).status).toBe(404);
  });

  it("says another revision when a value of the same length becomes protected, and not otherwise", async () => {
    const value = "ten-bytes!";
    expect(value).toHaveLength("[REDACTED]".length);
    const token = await put("same-size", `before ${value} after`);
    const cookie = await signIn(h.tokens.viewer);
    const row = async () => (await list(cookie)).find(({ file }) => file === token)!;
    const before = await row();
    expect(before).toMatchObject({ preview: "text", revision: expect.stringMatching(/^[0-9a-f]{32}$/) as string });
    // No hash of the contents, whole or in part.
    expect(sha256(`before ${value} after`)).not.toContain(before.revision);
    expect(await row()).toEqual(before);
    await h.stores.execution.addSensitivity(h.runs.alice, { sensitiveNames: [], secrets: [value] });
    const after = await row();
    expect(after).toMatchObject({ size: before.size, file: before.file, redacted: true, preview: "text" });
    expect(after.revision).not.toBe(before.revision);
    expect(await row()).toEqual(after);
  });

  it("answers unchanged for the revision it gave, until a file is added", async () => {
    const cookie = await signIn(h.tokens.viewer);
    const { result } = await rpc(cookie, "dashboard.files", { runId: h.runs.alice });
    const asked = { runId: h.runs.alice, since: result.revision };
    expect((await rpc(cookie, "dashboard.files", asked)).result.data).toEqual({ unchanged: true });
    await put("one-more", "x");
    expect((await rpc(cookie, "dashboard.files", asked)).result.data.files.state).toBe("ok");
  });

  it("describes the newest files up to its budget, lists the rest as recorded, and says when there are more", async () => {
    const { runId } = (await h.rpc(h.tokens.alice, "runs.start", { workflowId: "gated" })).body.result as {
      runId: string;
    };
    const producedBy = { runId, stepRunId: "s-1", agentId: "claude" };
    const cookie = await signIn(h.tokens.alice);
    // The older one is recorded as a picture and is none; reading it to find out is past the budget.
    await put("folder/older", "not a picture", { mediaType: "image/png", producedBy });
    // Nor is a text offered to be shown that nobody would say has changed.
    await put("unread", "some text", { producedBy });
    await put("newer", "x", { producedBy, size: DESCRIBED_MAX_BYTES });
    const opened = vi.spyOn(h.stores.artifacts, "bytes");
    const rows = await list(cookie, runId);
    expect(rows.map((row) => [row.name, row.mediaType, row.preview])).toEqual([
      ["newer.txt", "text/plain", "text"],
      ["unread", "text/plain", undefined],
      ["older", "image/png", "image"],
    ]);
    expect(opened).toHaveBeenCalledTimes(1);
    // The address has the last word, and it checks.
    expect((await get(cookie, rows[2]!.file!)).headers["content-type"]).toBe("application/octet-stream");

    for (let i = 0; i < PROJECTION_MAX_PAGE_SIZE; i++) await put(`file-${i}`, "x", { producedBy });
    const { result } = await rpc(cookie, "dashboard.files", { runId });
    expect(result.data.files.value.completeness).toBe("truncated");
    expect(result.data.files.value.items).toHaveLength(PROJECTION_MAX_PAGE_SIZE);
    expect(result.data.files.value.items[0].name).toBe(`file-${PROJECTION_MAX_PAGE_SIZE - 1}.txt`);
  });

  it("says that a file whose stored contents changed is not sent, and lists the others", async () => {
    const { runId } = (await h.rpc(h.tokens.alice, "runs.start", { workflowId: "gated" })).body.result as {
      runId: string;
    };
    const producedBy = { runId, stepRunId: "s-1", agentId: "claude" };
    await put("good", "x", { producedBy });
    await put("bad", "y", { producedBy });
    const original = h.stores.artifacts.bytes.bind(h.stores.artifacts);
    vi.spyOn(h.stores.artifacts, "bytes").mockImplementation(async (id) => {
      if ((await h.stores.artifacts.get(id))?.name !== "bad") return original(id);
      const { OrreryError } = await import("@orrery/core");
      throw new OrreryError("ARTIFACT_INVALID", "hash of bad does not match");
    });
    const rows = await list(await signIn(h.tokens.alice), runId);
    expect(rows).toMatchObject([
      { name: "bad", omitted: "the stored contents of this file do not match its record" },
      { name: "good.txt", preview: "text" },
    ]);
  });
});

describe("the page's own policy and the flags", () => {
  const csp = async (daemon: Harness) => (await send("/dashboard/", { daemon })).headers["content-security-policy"]!;

  const helloMethods = async (daemon: Harness) => {
    const { result } = (await daemon.rpc(daemon.tokens.owner, "hello", { client: "t", protocol: PROTOCOL_VERSION }))
      .body;
    return (result as { methods: string[] }).methods;
  };

  it("lets the page play from its own origin, and says so in the session", async () => {
    expect(await helloMethods(h)).toContain("dashboard.files");
    expect(await csp(h)).toMatch(/img-src 'self' data:;.*; media-src 'self'$/);
    const cookie = await signIn(h.tokens.viewer);
    expect((await rpc(cookie, "dashboard.session")).result.data.files).toBe(true);
    // The policy of everything else under the path is as it was.
    expect((await send("/dashboard/none.js")).headers["content-security-policy"]).not.toContain("media-src");
  });

  it("with remote-files off: no method, no address, no word of either", async () => {
    const off = await started("daemon-dashboard", "");
    try {
      const cookie = await signIn(off.tokens.owner, { daemon: off });
      const token = fileToken({ kind: "artifact", artifactId: "art_1" })!;
      const headers = { cookie };
      const [address, unknown] = [
        await send(`${DASHBOARD_FILES_PATH}${token}`, { daemon: off, headers }),
        await send("/dashboard/api/nothing-here", { daemon: off, headers }),
      ];
      expect([address.status, address.bytes.toString()]).toEqual([404, unknown.bytes.toString()]);
      const reply = await rpc(cookie, "dashboard.files", { runId: off.runs.alice }, off);
      expect(reply).toEqual(await rpc(cookie, "dashboard.nothing-here", { runId: off.runs.alice }, off));
      const [bearer, nothing] = [
        await off.rpc(off.tokens.owner, "dashboard.files", { runId: off.runs.alice }),
        await off.rpc(off.tokens.owner, "dashboard.nothing-here"),
      ];
      expect(bearer.body.error!.code).toBe(nothing.body.error!.code);
      expect(await helloMethods(off)).not.toContain("dashboard.files");
      expect((await rpc(cookie, "dashboard.session", {}, off)).result.data).not.toHaveProperty("files");
      expect(await csp(off)).not.toContain("media-src");
    } finally {
      await off.close();
    }
  });

  it("with daemon-dashboard off: neither, though files.stat is there", async () => {
    const off = await started("", "remote-files");
    try {
      const token = fileToken({ kind: "artifact", artifactId: "art_1" })!;
      expect((await send(`${DASHBOARD_FILES_PATH}${token}`, { daemon: off })).status).toBe(404);
      expect(await helloMethods(off)).not.toContain("dashboard.files");
      const stat = await off.rpc(off.tokens.owner, "files.stat", { ref: { kind: "artifact", artifactId: "art_1" } });
      expect(stat.body.error!.code).toBe("ARTIFACT_MISSING");
    } finally {
      await off.close();
    }
  });
});
