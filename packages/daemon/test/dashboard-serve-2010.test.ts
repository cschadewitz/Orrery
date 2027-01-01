/**
 * #2010: the `dashboard` credential preset, and the dashboard reached the way `orrery serve
 * --dashboard` mounts it: on loopback and, through a harness that speaks as `tailscale serve`
 * over the ingress Unix socket, on the tailnet ingress. Synthetic credentials and hosts only.
 */
import { request, type IncomingHttpHeaders } from "node:http";
import { chmod, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import { hostResourceFixture } from "@orrery/protocol";
import { createDaemonIdentity, type HostResourceReadSource } from "@orrery/daemon";
import { CredentialStore, PRESET_NAMES, PRESETS } from "../src/auth/index.js";
import { harness, type Harness } from "./security-harness.js";

const linux = process.platform === "linux";
/** The tailnet HTTPS name `orrery serve --dashboard` reads from `CertDomains`. */
const INGRESS_ORIGIN = "https://daemon.tailnet-example.ts.net";
const SHELL = '<!doctype html><html lang="en"><head><title>Orrery dashboard</title></head><body></body></html>\n';
const assets = {
  get: (path: string) =>
    path === "index.html"
      ? { bytes: Buffer.from(SHELL), contentType: "text/html; charset=utf-8", hash: "y" }
      : undefined,
};

describe("the dashboard preset", () => {
  it("is the viewer's grants plus host telemetry, over every workflow and run", () => {
    expect(PRESET_NAMES).toContain("dashboard");
    expect([...PRESETS.dashboard.permissions].sort()).toEqual(
      [...PRESETS.viewer.permissions, "host.telemetry.read"].sort(),
    );
    expect(PRESETS.dashboard.scope).toEqual({ workflows: "*", runs: "all" });
    expect("secrets" in PRESETS.dashboard).toBe(false);
    expect("capabilities" in PRESETS.dashboard).toBe(false);
  });

  it("writes a record the previous release's parser reads without error", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-preset-"));
    try {
      const file = join(dir, "credentials.json");
      const credentials = new CredentialStore({ file });
      const issued = await credentials.issue({ principal: "browser", preset: "dashboard", label: "phone" });
      await credentials.issue({ principal: "watcher", preset: "viewer" });
      // The 0.8.2 reader, frozen here: its permission names and its credential record schema.
      const OLD_PERMISSIONS = [
        "host.telemetry.read",
        "runs.read",
        "artifacts.read",
        "workflows.read",
        "runs.start",
        "runs.control",
        "inputs.answer",
        "permissions.grant",
        "claims.release",
        "plan.read",
        "plan.write",
        "agents.read",
        "agents.ping",
        "config.read",
        "config.write",
        "daemon.maintenance",
        "secrets.read",
        "secrets.use",
        "capabilities.use",
      ] as const;
      const OldRecord = z.object({
        id: z.string().regex(/^[A-Za-z0-9_-]{12}$/),
        principal: z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._@-]{0,63}$/),
        label: z.string().max(200).optional(),
        secretSha256: z.string().regex(/^[0-9a-f]{64}$/),
        permissions: z.array(z.enum(OLD_PERMISSIONS)),
        scope: z.object({
          workflows: z.union([z.literal("*"), z.array(z.string().min(1))]),
          runs: z.enum(["all", "owned"]),
        }),
        createdAt: z.string(),
        expiresAt: z.string().optional(),
        revokedAt: z.string().optional(),
        bootstrap: z.literal(true).optional(),
      });
      const OldFile = z.object({ version: z.literal(1), credentials: z.array(OldRecord) });
      const old = OldFile.parse(JSON.parse(await readFile(file, "utf8")));
      const record = old.credentials.find((c) => c.id === issued.credential.id);
      expect(record?.permissions.slice().sort()).toEqual([...PRESETS.dashboard.permissions].sort());
      // The record names permissions, never the preset it came from.
      expect(JSON.stringify(record)).not.toContain('"dashboard"');
      // `auth list` shows it as any other credential.
      expect(credentials.list().map((c) => c.principal)).toEqual(["browser", "watcher"]);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: Record<string, unknown> | undefined;
}

type Target = { listener: "main"; url: string } | { listener: "tailnet-ingress"; socketPath: string };

/**
 * What a page on `target` sends. On the ingress, what `tailscale serve` relays in front of the
 * Unix socket backend: `Host: localhost`, https, the browser's name and its tailnet address.
 */
function pageHeaders(target: Target): Record<string, string> {
  const own =
    target.listener === "main"
      ? { origin: target.url }
      : {
          host: "localhost",
          origin: INGRESS_ORIGIN,
          "x-forwarded-proto": "https",
          "x-forwarded-host": new URL(INGRESS_ORIGIN).host,
          "x-forwarded-for": "100.64.0.9",
          "tailscale-user-login": "owner@example.com",
        };
  return { ...own, "x-orrery-dashboard": "1", "content-type": "application/json", "sec-fetch-site": "same-origin" };
}

function send(
  target: Target,
  path: string,
  { method = "GET", headers, body }: { method?: string; headers?: Record<string, string>; body?: string } = {},
): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const all = headers ?? pageHeaders(target);
    const done = (res: import("node:http").IncomingMessage) => {
      const chunks: Buffer[] = [];
      res.on("data", (c: Buffer) => chunks.push(c));
      res.on("end", () => {
        const text = Buffer.concat(chunks).toString("utf8");
        let json: Reply["json"];
        try {
          json = text ? (JSON.parse(text) as Reply["json"]) : undefined;
        } catch {
          json = undefined;
        }
        resolve({ status: res.statusCode ?? 0, headers: res.headers, text, json });
      });
    };
    const req =
      target.listener === "main"
        ? request(new URL(path, target.url), { method, headers: all }, done)
        : request({ socketPath: target.socketPath, path, method, headers: all }, done);
    req.on("error", reject);
    req.end(body);
  });
}

const signIn = (target: Target, credential: string, headers: Record<string, string> = {}) =>
  send(target, "/dashboard/api/session", {
    method: "POST",
    headers: { ...pageHeaders(target), ...headers },
    body: JSON.stringify({ credential }),
  });
const cookieOf = (reply: Reply) => (reply.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;
const rpc = (target: Target, cookie: string, method: string) =>
  send(target, "/dashboard/api/rpc", {
    method: "POST",
    headers: { ...pageHeaders(target), cookie },
    body: JSON.stringify({ kind: "request", id: 3, method, params: {} }),
  });

describe("a daemon serving the dashboard as `serve --dashboard` mounts it", () => {
  let h: Harness;
  let dir: string;
  let credentials: CredentialStore;
  let tokens: { dashboard: string; viewer: string };
  let targets: Target[];

  beforeAll(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-2010-"));
    await chmod(dir, 0o700);
    credentials = new CredentialStore();
    tokens = {
      dashboard: (await credentials.issue({ principal: "browser", preset: "dashboard" })).token,
      viewer: (await credentials.issue({ principal: "watcher", preset: "viewer" })).token,
    };
    const identity = createDaemonIdentity("33333333-3333-4333-8333-333333333333");
    const hostResourceSource: HostResourceReadSource = {
      snapshot: async () => JSON.stringify({ ...hostResourceFixture(), daemonInstanceId: identity.instanceId }),
    };
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    h = await harness({ credentials }, undefined, {
      identity,
      hostResourceSource,
      dashboard: {
        assets,
        listeners: linux ? ["main", "tailnet-ingress"] : ["main"],
        ...(linux ? { ingressOrigin: INGRESS_ORIGIN } : {}),
      },
      ...(linux ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
    });
    vi.unstubAllEnvs();
    targets = [
      { listener: "main", url: h.daemon.url },
      ...(linux ? [{ listener: "tailnet-ingress", socketPath: h.daemon.ingressSocket! } as const] : []),
    ];
  });
  afterAll(async () => {
    await h?.close();
    await rm(dir, { recursive: true, force: true });
  });

  it("reaches the sign-in page and signs in on every listener", async () => {
    for (const target of targets) {
      const page = await send(target, "/dashboard/", {
        headers: {
          ...pageHeaders(target),
          "sec-fetch-site": "none",
          "sec-fetch-mode": "navigate",
          "sec-fetch-dest": "document",
        },
      });
      expect([page.status, page.text], target.listener).toEqual([200, SHELL]);
      const reply = await signIn(target, tokens.dashboard);
      expect(reply.status, target.listener).toBe(200);
      expect(reply.json).toMatchObject({ principal: "browser", listener: target.listener });
      expect(cookieOf(reply)).toMatch(target.listener === "main" ? /^orrery-dash=/ : /^__Host-orrery-dash=/);
    }
  });

  it.runIf(linux)("refuses the same requests marked as Funnel, or not forwarded as https", async () => {
    const ingress = targets.find((t) => t.listener === "tailnet-ingress")!;
    const funnel = { "tailscale-funnel-request": "?1" };
    expect((await send(ingress, "/dashboard/", { headers: { ...pageHeaders(ingress), ...funnel } })).status).toBe(403);
    expect((await signIn(ingress, tokens.dashboard, funnel)).status).toBe(403);
    const { "x-forwarded-proto": _proto, ...notHttps } = pageHeaders(ingress);
    expect((await send(ingress, "/dashboard/", { headers: notHttps })).status).toBe(403);
    expect(
      (
        await send(ingress, "/dashboard/api/session", {
          method: "POST",
          headers: notHttps,
          body: JSON.stringify({ credential: tokens.dashboard }),
        })
      ).status,
    ).toBe(403);
    // A page on another origin, or a forwarded name that is not the configured one, is refused too.
    expect((await signIn(ingress, tokens.dashboard, { origin: "https://localhost" })).status).toBe(403);
    expect((await signIn(ingress, tokens.dashboard, { "x-forwarded-host": "localhost" })).status).toBe(403);
  });

  it("shows host resources to a dashboard session, and 'no access' (forbidden) to a viewer's", async () => {
    for (const target of targets) {
      const states: Record<string, unknown> = {};
      for (const who of ["dashboard", "viewer"] as const) {
        const cookie = cookieOf(await signIn(target, tokens[who]));
        const session = (await rpc(target, cookie, "dashboard.session")).json as {
          ok: boolean;
          result: { data: { sections: Record<string, string> } };
        };
        expect(session.ok, `${target.listener} ${who}`).toBe(true);
        const overview = (await rpc(target, cookie, "dashboard.overview")).json as {
          ok: boolean;
          result: { data: { host: { state: string } } };
        };
        expect(overview.ok, `${target.listener} ${who}`).toBe(true);
        states[who] = { section: session.result.data.sections.host, host: overview.result.data.host.state };
      }
      expect(states.viewer, target.listener).toEqual({ section: "forbidden", host: "forbidden" });
      // One collector serves the daemon once per interval, so a later read may find it busy; never forbidden.
      expect((states.dashboard as { section: string }).section, target.listener).toBe("ok");
      expect(["ok", "unavailable"], target.listener).toContain((states.dashboard as { host: string }).host);
    }
  });
});
