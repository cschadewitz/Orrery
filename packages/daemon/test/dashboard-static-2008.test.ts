/**
 * #2008: the dashboard's static files, served through the #2003 seam. A request reaches them only
 * on a listener the option lists, behind that listener's transport gate and the static route's
 * own guard; the files come only from the mount's `AssetSource`; every response under
 * `/dashboard/` carries the policy headers.
 */
import { request } from "node:http";
import { createHash } from "node:crypto";
import { chmod, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DASHBOARD_CSP, DASHBOARD_HEADERS, startDaemon, type AssetSource, type DaemonHandle } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, type ResourceResolver } from "../src/auth/index.js";
import { staticTarget } from "../src/dashboard/static.js";

const linux = process.platform === "linux";
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};

const SHELL = '<!doctype html><script type="module" src="/dashboard/assets/index-AbCdEf12.js"></script>';
const SCRIPT = "document.title = 'x';";
const FILES: Record<string, { text: string; contentType: string }> = {
  "index.html": { text: SHELL, contentType: "text/html; charset=utf-8" },
  "assets/index-AbCdEf12.js": { text: SCRIPT, contentType: "text/javascript; charset=utf-8" },
  "robots.txt": { text: "User-agent: *\nDisallow: /\n", contentType: "text/plain; charset=utf-8" },
};

/** A bundle that records every path it is asked for. */
function bundle(files = FILES): AssetSource & { asked: string[] } {
  const asked: string[] = [];
  return {
    asked,
    get(path) {
      asked.push(path);
      const file = files[path];
      if (!file) return undefined;
      const bytes = new TextEncoder().encode(file.text);
      return { bytes, contentType: file.contentType, hash: createHash("sha256").update(bytes).digest("hex") };
    },
  };
}

interface Reply {
  status: number;
  headers: Record<string, string | string[] | undefined>;
  body: string;
}
type Target = { url: string } | { socketPath: string };
function send(target: Target, path: string, method = "GET", headers: Record<string, string> = {}): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const done = (res: import("node:http").IncomingMessage) => {
      const chunks: Buffer[] = [];
      res.on("data", (chunk: Buffer) => chunks.push(chunk));
      res.on("end", () =>
        resolve({ status: res.statusCode ?? 0, headers: res.headers, body: Buffer.concat(chunks).toString("utf8") }),
      );
    };
    const req =
      "url" in target
        ? // The path goes on the wire as written: `new URL` would resolve `..` before sending.
          request({ host: new URL(target.url).hostname, port: new URL(target.url).port, path, method, headers }, done)
        : request({ socketPath: target.socketPath, path, method, headers }, done);
    req.on("error", reject);
    req.end();
  });
}

/** The policy headers, as a reply carries them. */
function expectPolicy(reply: Reply, label: string) {
  for (const [name, value] of Object.entries(DASHBOARD_HEADERS))
    if (name !== "cache-control") expect(reply.headers[name], `${label}: ${name}`).toBe(value);
  expect(reply.headers["cache-control"], label).toBeDefined();
  expect(
    Object.keys(reply.headers).filter((name) => name.startsWith("access-control-")),
    label,
  ).toEqual([]);
}

let dir: string;
let daemon: DaemonHandle | undefined;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-static-"));
  await chmod(dir, 0o700);
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await daemon?.close();
  daemon = undefined;
  await rm(dir, { recursive: true, force: true });
});

/** The tailnet HTTPS name the ingress tests configure (#2006's `ingressOrigin`). */
const INGRESS_ORIGIN = "https://orrery.tailnet-example.ts.net";

async function start(
  assets: AssetSource,
  {
    flag = true,
    listeners = ["main"],
    ingress = false,
  }: { flag?: boolean; listeners?: ("main" | "tailnet-ingress")[]; ingress?: boolean } = {},
) {
  vi.stubEnv("ORRERY_INCUBATING", flag ? "daemon-dashboard" : "");
  daemon = await startDaemon({
    orreryVersion: "0",
    capabilities: [],
    auth: { mode: "token", credentials: new CredentialStore(), ownership: new OwnershipStore(), resolver },
    dashboard: {
      assets,
      listeners,
      ...(listeners.includes("tailnet-ingress") ? { ingressOrigin: INGRESS_ORIGIN } : {}),
    },
    ...(ingress ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
  });
  return daemon;
}

describe("staticTarget", () => {
  it.each([
    ["/dashboard", { kind: "redirect" }],
    ["/dashboard/", { kind: "shell" }],
    ["/dashboard/index.html", { kind: "shell" }],
    ["/dashboard/runs", { kind: "shell" }],
    ["/dashboard/runs/", { kind: "shell" }],
    ["/dashboard/runs/run_01ABC", { kind: "shell" }],
    ["/dashboard/assets/index-AbCdEf12.js", { kind: "file", file: "assets/index-AbCdEf12.js", immutable: true }],
    ["/dashboard/robots.txt", { kind: "file", file: "robots.txt", immutable: false }],
  ] as const)("%s", (path, target) => {
    expect(staticTarget(path)).toEqual(target);
  });

  it.each([
    "/dashboard/../etc/passwd",
    "/dashboard/assets/../index.html",
    "/dashboard/./index.html",
    "/dashboard//index.html",
    "/dashboard/assets//x.js",
    "/dashboard/%2e%2e/etc/passwd",
    "/dashboard/assets/%2e%2e%2findex.html",
    "/dashboard/assets/index-AbCdEf12.js%00",
    "/dashboard/%69ndex.html",
    "/dashboard/..%2f..%2fetc%2fpasswd",
    "/dashboard/assets\\..\\index.html",
    "/dashboard/assets/",
    "/dashboard/assets",
    "/dashboard/robots.txt/",
    "/dashboard/a b",
    "/dashboard/ünïcode",
    "/dashboardx",
  ])("%s is not found, by its text alone", (path) => {
    expect(staticTarget(path)).toEqual({ kind: "not-found" });
  });
});

describe("serving the web bundle", () => {
  it("answers the shell with no-store and every policy header, on every navigation path", async () => {
    const handle = await start(bundle());
    for (const path of ["/dashboard/", "/dashboard/index.html", "/dashboard/runs/run_01ABC", "/dashboard/?tab=runs"]) {
      const reply = await send({ url: handle.url }, path);
      expect(reply.status, path).toBe(200);
      expect(reply.body, path).toBe(SHELL);
      expect(reply.headers["content-type"], path).toBe("text/html; charset=utf-8");
      expect(reply.headers["cache-control"], path).toBe("no-store");
      expect(reply.headers["content-security-policy"], path).toBe(DASHBOARD_CSP);
      expectPolicy(reply, path);
    }
  });

  it("answers a hashed asset as immutable, with its hash as the ETag", async () => {
    const handle = await start(bundle());
    const reply = await send({ url: handle.url }, "/dashboard/assets/index-AbCdEf12.js");
    expect(reply.status).toBe(200);
    expect(reply.body).toBe(SCRIPT);
    expect(reply.headers["content-type"]).toBe("text/javascript; charset=utf-8");
    expect(reply.headers["cache-control"]).toBe("public, max-age=31536000, immutable");
    expect(reply.headers.etag).toBe(`"${createHash("sha256").update(SCRIPT).digest("hex")}"`);
    expectPolicy(reply, "asset");
    const other = await send({ url: handle.url }, "/dashboard/robots.txt");
    expect([other.status, other.headers["cache-control"]]).toEqual([200, "no-cache"]);
  });

  it("answers HEAD without a body and redirects /dashboard to /dashboard/", async () => {
    const handle = await start(bundle());
    const head = await send({ url: handle.url }, "/dashboard/", "HEAD");
    expect([head.status, head.body, head.headers["content-length"]]).toEqual([200, "", String(SHELL.length)]);
    const redirect = await send({ url: handle.url }, "/dashboard");
    expect([redirect.status, redirect.headers.location]).toEqual([308, "/dashboard/"]);
    expectPolicy(redirect, "redirect");
  });

  it("answers 404 for a file the bundle does not hold, with the policy headers", async () => {
    const handle = await start(bundle());
    for (const path of ["/dashboard/assets/missing-00000000.js", "/dashboard/favicon.ico"]) {
      const reply = await send({ url: handle.url }, path);
      expect(reply.status, path).toBe(404);
      expect(reply.headers["cache-control"], path).toBe("no-store");
      expectPolicy(reply, path);
    }
  });

  it("answers 404 for traversal and encoded paths without asking the source for them", async () => {
    const assets = bundle();
    const handle = await start(assets);
    const paths = [
      "/dashboard/../package.json",
      "/dashboard/assets/../../../../etc/passwd",
      "/dashboard/%2e%2e/%2e%2e/etc/passwd",
      "/dashboard/assets/..%2f..%2findex.html",
      "/dashboard/%2Fetc%2Fpasswd",
      "/dashboard/assets/index-AbCdEf12.js%00.html",
      "/dashboard/%69ndex.html",
      "/dashboard/assets\\..\\..\\package.json",
      "/dashboard//etc/passwd",
    ];
    for (const path of paths) {
      assets.asked.length = 0;
      const reply = await send({ url: handle.url }, path);
      expect(reply.status, path).toBe(404);
      expectPolicy(reply, path);
      // Only the shell is looked up (to tell a missing bundle from a missing file); never the path.
      expect(assets.asked, path).toEqual(["index.html"]);
    }
  });

  it("answers 503 on every path when the build carries no web bundle, and the rest still works", async () => {
    const handle = await start(bundle({}));
    for (const path of ["/dashboard/", "/dashboard/runs", "/dashboard/assets/index-AbCdEf12.js"]) {
      const reply = await send({ url: handle.url }, path);
      expect(reply.status, path).toBe(503);
      expect(reply.body, path).toMatch(/web bundle is not part of this build/);
      expectPolicy(reply, path);
    }
    expect((await fetch(`${handle.url}/health`)).status).toBe(200);
  });

  it("leaves /dashboard/api/ to the data routes: no static file answers there", async () => {
    const assets = bundle();
    const handle = await start(assets);
    // A path under /dashboard/api/ that no data route (#2006) answers falls through to the 404.
    const reply = await send({ url: handle.url }, "/dashboard/api/nothing-here");
    expect(reply.status).toBe(404);
    expect(reply.headers["content-type"]).toBe("application/json");
    expectPolicy(reply, "api");
    expect(assets.asked).toEqual([]);
  });
});

describe("the static route's guard", () => {
  it("answers only GET and HEAD", async () => {
    const handle = await start(bundle());
    for (const method of ["POST", "PUT", "DELETE", "OPTIONS"]) {
      const reply = await send({ url: handle.url }, "/dashboard/", method);
      expect([reply.status, reply.headers.allow], method).toEqual([405, "GET, HEAD"]);
      expectPolicy(reply, method);
    }
  });

  it("refuses an Origin that is not the listener's own, and allows its own", async () => {
    const handle = await start(bundle());
    const own = new URL(handle.url).origin;
    for (const origin of ["https://elsewhere.example", "null", `https://${new URL(handle.url).host}`]) {
      const reply = await send({ url: handle.url }, "/dashboard/assets/index-AbCdEf12.js", "GET", { origin });
      expect(reply.status, origin).toBe(403);
      expectPolicy(reply, origin);
    }
    expect(
      (await send({ url: handle.url }, "/dashboard/assets/index-AbCdEf12.js", "GET", { origin: own })).status,
    ).toBe(200);
  });

  it("on loopback, refuses the tailnet page's HTTPS Origin and a `localhost` one that is not this listener's", async () => {
    const assets = bundle();
    const handle = await start(assets);
    const { port } = new URL(handle.url);
    for (const origin of [
      "https://orrery.tailnet-example.ts.net",
      "https://localhost",
      `http://localhost:${Number(port) + 1}`,
    ]) {
      for (const path of ["/dashboard/", "/dashboard/assets/index-AbCdEf12.js"]) {
        const reply = await send({ url: handle.url }, path, "GET", { origin });
        expect(reply.status, `${origin} ${path}`).toBe(403);
        expectPolicy(reply, origin);
      }
    }
    expect(assets.asked).toEqual([]);
  });

  it("refuses a subresource another site asks for, but lets another site link to the page", async () => {
    const handle = await start(bundle());
    const asset = "/dashboard/assets/index-AbCdEf12.js";
    const fetchFrom = (site: string, mode: string, dest: string, path = asset) =>
      send({ url: handle.url }, path, "GET", {
        "sec-fetch-site": site,
        "sec-fetch-mode": mode,
        "sec-fetch-dest": dest,
      });
    expect((await fetchFrom("same-origin", "cors", "script")).status).toBe(200);
    expect((await fetchFrom("none", "navigate", "document", "/dashboard/")).status).toBe(200);
    expect((await fetchFrom("cross-site", "navigate", "document", "/dashboard/")).status).toBe(200);
    for (const site of ["cross-site", "same-site"]) {
      expect((await fetchFrom(site, "no-cors", "script")).status, site).toBe(403);
      expect((await fetchFrom(site, "navigate", "document")).status, site).toBe(403);
      expect((await fetchFrom(site, "navigate", "iframe", "/dashboard/")).status, site).toBe(403);
      expect((await fetchFrom(site, "cors", "empty", "/dashboard/")).status, site).toBe(403);
    }
  });

  it("runs behind the transport gate: a refused request gets the refusal, with the policy headers", async () => {
    const assets = bundle();
    const handle = await start(assets);
    const refusals: [string, Record<string, string>, number][] = [
      ["/dashboard/", { host: "dashboard.example" }, 403],
      ["/dashboard/", { "x-forwarded-for": "203.0.113.9" }, 403],
      ["/dashboard/", { "tailscale-funnel-request": "?1" }, 403],
      ["/dashboard/?token=x", {}, 401],
    ];
    for (const [path, headers, status] of refusals) {
      const reply = await send({ url: handle.url }, path, "GET", headers);
      expect(reply.status, path).toBe(status);
      expectPolicy(reply, JSON.stringify(headers));
    }
    expect(assets.asked).toEqual([]);
  });
});

describe("where the files are not served", () => {
  const ordinary = { status: 404, contentType: "application/json" };
  const look = async (url: string) => {
    const reply = await send({ url }, "/dashboard/");
    return {
      status: reply.status,
      contentType: reply.headers["content-type"],
      csp: reply.headers["content-security-policy"],
    };
  };

  it("serves nothing with the flag off", async () => {
    const assets = bundle();
    const handle = await start(assets, { flag: false });
    expect(await look(handle.url)).toEqual({ ...ordinary, csp: undefined });
    expect(assets.asked).toEqual([]);
  });

  it("serves nothing on a listener the option does not list", async () => {
    const assets = bundle();
    const handle = await start(assets, { listeners: [] });
    expect(await look(handle.url)).toEqual({ ...ordinary, csp: undefined });
    expect(assets.asked).toEqual([]);
  });

  // Loopback only for now: the tailnet mount follows once #2053's configured ingress-origin
  // rule lands. Until then the route refuses the ingress listener outright.
  describe.runIf(linux)("on the tailnet ingress, until #2053's origin rule lands", () => {
    /** What `tailscale serve` relays: backend `Host: localhost`, the page's HTTPS origin. */
    const PAGE_ORIGIN = INGRESS_ORIGIN;
    const proxied = { "x-forwarded-proto": "https", host: "localhost" };

    it("refuses the proxy-shaped request carrying the legitimate external Origin", async () => {
      const assets = bundle();
      const handle = await start(assets, { listeners: ["tailnet-ingress"], ingress: true });
      const socket = { socketPath: handle.ingressSocket! };
      const requests: [string, Record<string, string>][] = [
        [
          "/dashboard/",
          { ...proxied, "sec-fetch-site": "none", "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" },
        ],
        ["/dashboard/assets/index-AbCdEf12.js", { ...proxied, origin: PAGE_ORIGIN, "sec-fetch-site": "same-origin" }],
        ["/dashboard/robots.txt", { ...proxied, origin: PAGE_ORIGIN }],
        ["/dashboard/assets/index-AbCdEf12.js", { ...proxied, origin: "https://localhost" }],
        ["/dashboard/assets/index-AbCdEf12.js", { ...proxied, origin: "https://elsewhere.example" }],
      ];
      for (const [path, headers] of requests) {
        const reply = await send(socket, path, "GET", headers);
        expect(reply.status, `${path} ${headers.origin}`).toBe(404);
        expect(reply.body).toBe("Not found.\n");
        expectPolicy(reply, path);
      }
      expect(assets.asked).toEqual([]);
    });

    it("still answers the gate's refusals first, and leaves `main` unmounted when it is not listed", async () => {
      const assets = bundle();
      const handle = await start(assets, { listeners: ["tailnet-ingress"], ingress: true });
      const socket = { socketPath: handle.ingressSocket! };
      const funnel = await send(socket, "/dashboard/", "GET", { ...proxied, "tailscale-funnel-request": "?1" });
      expect(funnel.status).toBe(403);
      expectPolicy(funnel, "funnel");
      expect((await send(socket, "/dashboard/", "GET", { host: "localhost" })).status).toBe(403);
      expect(await look(handle.url)).toEqual({ ...ordinary, csp: undefined });
      expect(assets.asked).toEqual([]);
    });

    it("refuses the ingress while `main`, listed beside it, still serves", async () => {
      const assets = bundle();
      const handle = await start(assets, { listeners: ["main", "tailnet-ingress"], ingress: true });
      const socket = { socketPath: handle.ingressSocket! };
      expect((await send(socket, "/dashboard/", "GET", proxied)).status).toBe(404);
      expect(assets.asked).toEqual([]);
      const own = new URL(handle.url).origin;
      const asset = await send({ url: handle.url }, "/dashboard/assets/index-AbCdEf12.js", "GET", { origin: own });
      expect([asset.status, asset.body]).toEqual([200, SCRIPT]);
    });
  });
});
