/**
 * How the publish token reaches git (#1852, experimental flag `feedback-triggers`): only through the
 * one-shot credential helper, on a pipe of the one git process that contacts the remote, read at
 * the push once every check before it passed, and never in argv, the environment, a URL, git
 * config on disk, the outbox or git's returned output.
 *
 * A real git talks to a local smart-HTTP stand-in (`git http-backend` behind a Basic-auth check)
 * that serves the fixture's bare remote. The publisher only accepts an `https:` remote; the
 * runner below reaches that one as plain `http:` on loopback, the way the publisher tests reach
 * an `https:` remote as the local bare one, and changes nothing else. Skipped on Windows, where a
 * child's extra descriptor is not a pipe a shell helper can read (the v1 profile is Linux only).
 */
import { spawn } from "node:child_process";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { OrreryError } from "@orrery/core";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox } from "@orrery/store";
import type { BareRemote } from "@orrery/testing/bare-remote";
import {
  credentialEnv,
  GitPublisher,
  publisherGitEnv,
  spawnGit,
  type GitInvocation,
  type GitPushTarget,
} from "../src/triggers/publish/git-publisher.js";
import {
  commitIn,
  grantedAuthority,
  publishFixture,
  pushIntent,
  pushTarget,
} from "./feedback-git-publisher-fixture.js";

const TOKEN = "ghp_publishTokenCanary0123456789";
const BASIC = `Basic ${Buffer.from(`x-access-token:${TOKEN}`).toString("base64")}`;
const REPO_PATH = "/acme/widgets.git";

const cleanup: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
});

interface Seen {
  service: string;
  authorization: string | undefined;
}

/** `git http-backend` for `remote`, at `REPO_PATH`, behind Basic auth for exactly `TOKEN`. */
async function smartHttp(remote: BareRemote): Promise<{ port: number; seen: Seen[] }> {
  const seen: Seen[] = [];
  const handle = (req: IncomingMessage, res: ServerResponse) => {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const service = url.searchParams.get("service") ?? url.pathname.split("/").pop() ?? "";
    seen.push({ service, authorization: req.headers.authorization });
    if (!url.pathname.startsWith(`${REPO_PATH}/`)) {
      res.writeHead(404).end();
      return;
    }
    if (req.headers.authorization !== BASIC) {
      res.writeHead(401, { "WWW-Authenticate": 'Basic realm="stand-in"' }).end();
      return;
    }
    const cgi = spawn("git", ["http-backend"], {
      env: {
        ...remote.env,
        GIT_PROJECT_ROOT: dirname(remote.dir),
        GIT_HTTP_EXPORT_ALL: "1",
        PATH_INFO: `/${basename(remote.dir)}${url.pathname.slice(REPO_PATH.length)}`,
        QUERY_STRING: url.search.slice(1),
        REQUEST_METHOD: req.method ?? "GET",
        CONTENT_TYPE: req.headers["content-type"] ?? "",
        HTTP_CONTENT_ENCODING: req.headers["content-encoding"] ?? "",
        REMOTE_USER: "x-access-token",
        REMOTE_ADDR: "127.0.0.1",
      },
      stdio: ["pipe", "pipe", "ignore"],
    });
    req.pipe(cgi.stdin);
    const out: Buffer[] = [];
    cgi.stdout.on("data", (chunk: Buffer) => out.push(chunk));
    cgi.on("close", () => {
      const all = Buffer.concat(out);
      const end = all.indexOf("\r\n\r\n");
      const headers = all.subarray(0, Math.max(end, 0)).toString("latin1").split("\r\n");
      let status = 200;
      const fields: Record<string, string> = {};
      for (const line of headers) {
        const at = line.indexOf(":");
        if (at < 0) continue;
        const name = line.slice(0, at).trim();
        const value = line.slice(at + 1).trim();
        if (name.toLowerCase() === "status") status = Number.parseInt(value, 10);
        else fields[name] = value;
      }
      res.writeHead(status, fields).end(all.subarray(end < 0 ? all.length : end + 4));
    });
  };
  const server: Server = createServer(handle);
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  cleanup.push(() => new Promise((done) => server.close(done)));
  return { port: (server.address() as AddressInfo).port, seen };
}

async function setUp(lease: { held: boolean } = { held: true }) {
  const f = await publishFixture();
  cleanup.push(() => f.remote.close());
  const http = await smartHttp(f.remote);
  const https = `https://127.0.0.1:${http.port}${REPO_PATH}`;
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-publisher-"));
  cleanup.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const calls: GitInvocation[] = [];
  // The one substitution: this `https:` remote is reached as `http:` on loopback.
  const git = (call: GitInvocation) => {
    calls.push(call);
    const env = Object.fromEntries(
      Object.entries(call.env).map(([k, v]) => [
        k,
        v === https ? v.replace(/^https:/, "http:") : k === "ORRERY_PUBLISH_PROTOCOL" ? "http" : v,
      ]),
    );
    return spawnGit({ ...call, env });
  };
  const outbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
  const publisher = new GitPublisher({
    outbox,
    outboxId: "github-42",
    scratchRoot,
    git,
    // The publisher lease, as the caller's guard sees it.
    writeOptions: () => ({
      guard: () => {
        if (!lease.held) throw new OrreryError("REVISION_STALE", "the lease was lost", { reason: "fenced" });
      },
    }),
  });
  const asked: string[] = [];
  const target = (credential: () => Promise<string | undefined> = async () => TOKEN): GitPushTarget => ({
    ...pushTarget(https, f.objectsDir),
    credential: async (remoteUrl) => {
      asked.push(remoteUrl);
      return credential();
    },
  });
  return { f, http, https, scratchRoot, calls, outbox, publisher, target, asked };
}

/** Nothing of the token anywhere a git process could show it but the helper's pipe. */
function expectNoLeak(calls: readonly GitInvocation[]): void {
  const encoded = Buffer.from(`x-access-token:${TOKEN}`).toString("base64");
  for (const call of calls) {
    const visible = JSON.stringify({ args: call.args, env: call.env, input: call.input ?? "", cwd: call.cwd });
    expect(visible).not.toContain(TOKEN);
    expect(visible).not.toContain(encoded);
  }
  expect(JSON.stringify(process.env)).not.toContain(TOKEN);
}

const posix = process.platform !== "win32";

describe.skipIf(!posix)("the publish token reaches git only through the one-shot credential helper", () => {
  it("pushes over HTTP: one read, at the push, sent only after the remote asks", async () => {
    const { f, http, https, scratchRoot, calls, outbox, publisher, target, asked } = await setUp();
    const result = await publisher.publish(f.intent, target());
    expect(result).toMatchObject({ state: "success", outcome: { remoteHead: f.candidate } });
    expect(await f.remote.head("feature")).toBe(f.candidate);
    // Read once, for the authority's own remote.
    expect(asked).toEqual([https]);
    // Only the process that contacts the remote has it, on its pipe, never on argv or in env.
    expect(calls.filter((c) => c.credential !== undefined).map((c) => c.args[0])).toEqual(["push"]);
    expect(calls.find((c) => c.args[0] === "push")?.credential).toBe(TOKEN);
    expectNoLeak(calls);
    // The remote saw it only as the answer to its challenge, and only for this repository.
    const pushes = http.seen.filter((s) => s.service === "git-receive-pack");
    expect(pushes[0]?.authorization).toBeUndefined();
    expect(pushes.some((s) => s.authorization === BASIC)).toBe(true);
    expect(http.seen.every((s) => s.authorization === undefined || s.authorization === BASIC)).toBe(true);
    // Nothing on disk: the outbox and the scratch repository (removed).
    expect(JSON.stringify(await outbox.list("github-42"))).not.toContain(TOKEN);
    expect(await readdir(scratchRoot)).toEqual([]);
  });

  it("a push held before it opens no secret: a candidate that is not a fast-forward, a refused authority", async () => {
    const { f, http, publisher, target, asked, https } = await setUp();
    // Not a descendant of the expected head.
    const stray = await commitIn(f.remote, f.clone, f.remote.seed, "stray.txt");
    expect(await publisher.publish(pushIntent(f.head, stray, "push-stray"), target())).toMatchObject({
      state: "held",
      outcome: { reason: "candidate-mismatch" },
    });
    // The authority read again at the push refuses it.
    let reads = 0;
    const refusing: GitPushTarget = {
      ...target(),
      authority: async () =>
        ++reads > 1 ? { ...grantedAuthority(https), refusal: "binding-disabled" } : grantedAuthority(https),
    };
    expect(await publisher.publish(pushIntent(f.head, f.candidate, "push-refused"), refusing)).toMatchObject({
      state: "held",
      outcome: { reason: "binding-disabled" },
    });
    // A gate's hold.
    await publisher.hold(pushIntent(f.head, f.candidate, "push-gated"), "verify-provisional");
    expect(asked).toEqual([]);
    expect(http.seen).toEqual([]);
    expect(await f.remote.head("feature")).toBe(f.head);
  });

  it("holds with publisher-secret-unavailable for no token, a failing read or one git cannot be handed", async () => {
    const { f, http, calls, outbox, publisher, target } = await setUp();
    const resolvers = [
      async () => undefined,
      () => Promise.reject(new Error(`refused ${TOKEN}`)),
      async () => "",
      async () => `${TOKEN}\nprotocol=https`,
    ];
    for (const [i, credential] of resolvers.entries())
      expect(await publisher.publish(pushIntent(f.head, f.candidate, `push-${i}`), target(credential))).toMatchObject({
        state: "held",
        outcome: { reason: "publisher-secret-unavailable" },
      });
    expect(http.seen).toEqual([]);
    expect(calls.some((c) => c.credential !== undefined)).toBe(false);
    expect(JSON.stringify(await outbox.list("github-42"))).not.toContain(TOKEN);
    expect(await f.remote.head("feature")).toBe(f.head);
  });

  it("reads an open push's remote with the token, and sends it again only when the caller allows", async () => {
    const { f, http, calls, outbox, publisher, target } = await setUp();
    await outbox.recordIntent("github-42", f.intent);
    // Provisional evidence: read, never sent again.
    expect(await publisher.reconcile(f.intent, target(), { resendRefusal: "verify-provisional" })).toMatchObject({
      state: "pending",
      blocked: "verify-provisional",
    });
    expect(http.seen.some((s) => s.service === "git-upload-pack" && s.authorization === BASIC)).toBe(true);
    expect(http.seen.some((s) => s.service === "git-receive-pack")).toBe(false);
    expect(calls.filter((c) => c.credential !== undefined).map((c) => c.args[0])).toEqual(["ls-remote"]);
    // No token to read with: read without one, which this remote refuses, so the outcome is
    // unknown (`uncertain`, still open), and nothing is sent.
    expect(
      await publisher.reconcile(
        f.intent,
        target(async () => undefined),
      ),
    ).toMatchObject({
      state: "uncertain",
      outcome: { reason: "effect-uncertain" },
    });
    expect(http.seen.some((s) => s.service === "git-receive-pack")).toBe(false);
    // Allowed: read, then pushed with a token read again at the push.
    expect(await publisher.reconcile(f.intent, target())).toMatchObject({ state: "success" });
    expect(await f.remote.head("feature")).toBe(f.candidate);
    expectNoLeak(calls);
  });
});

describe.skipIf(!posix)("the authority and lease are checked again after the token is read", () => {
  const pushes = (calls: readonly GitInvocation[]) => calls.filter((c) => c.args[0] === "push");

  it("holds a new push when the binding, its ref or its remote changed while the token was read", async () => {
    const changes = [
      [{ bindingRevision: 2 }, "binding-not-current"],
      [{ ref: "refs/heads/renamed" }, "protected-ref"],
      [{ refusal: "binding-disabled" as const }, "binding-disabled"],
      [{ remoteUrl: "https://127.0.0.1:1/acme/widgets.git" }, "repository-mismatch"],
    ] as const;
    const { f, http, https, calls, publisher, target } = await setUp();
    for (const [i, [change, reason]] of changes.entries()) {
      let now = grantedAuthority(https);
      const base = target(async () => {
        // The update lands while the secret is being read.
        now = { ...now, ...change };
        return TOKEN;
      });
      const result = await publisher.publish(pushIntent(f.head, f.candidate, `push-${i}`), {
        ...base,
        authority: async () => now,
      });
      expect(result).toMatchObject({ state: "held", outcome: { reason } });
    }
    expect(pushes(calls)).toEqual([]);
    expect(calls.some((c) => c.credential !== undefined)).toBe(false);
    expect(http.seen).toEqual([]);
    expect(await f.remote.head("feature")).toBe(f.head);
  });

  it("sends nothing when the lease is lost while the token was read", async () => {
    const lease = { held: true };
    const { f, http, calls, outbox, publisher, target } = await setUp(lease);
    const lose = target(async () => {
      lease.held = false;
      return TOKEN;
    });
    await expect(publisher.publish(f.intent, lose)).rejects.toMatchObject({ code: "REVISION_STALE" });
    expect(pushes(calls)).toEqual([]);
    expect(http.seen).toEqual([]);
    // Recorded before the push and never sent: open, for the next holder to read.
    expect(await outbox.get("github-42", f.intent.effectId)).toMatchObject({ state: "pending" });
    expect(await f.remote.head("feature")).toBe(f.head);
  });

  it("leaves an open push open, unsent, when the binding changed while the token for its resend was read", async () => {
    const { f, http, https, calls, outbox, publisher, target } = await setUp();
    await outbox.recordIntent("github-42", f.intent);
    let now = grantedAuthority(https);
    let reads = 0;
    const base = target(async () => {
      // The first read is for reading the remote; the second, for the resend.
      if (++reads === 2) now = { ...now, bindingRevision: 2 };
      return TOKEN;
    });
    expect(await publisher.reconcile(f.intent, { ...base, authority: async () => now })).toMatchObject({
      state: "pending",
      blocked: "binding-not-current",
    });
    expect(reads).toBe(2);
    expect(pushes(calls)).toEqual([]);
    expect(http.seen.some((s) => s.service === "git-receive-pack")).toBe(false);
    expect(await f.remote.head("feature")).toBe(f.head);
  });
});

describe.skipIf(!posix)("the one-shot credential helper", () => {
  const remote = "https://github.test/acme/widgets.git";
  const fill = async (request: string, credential: string | null = TOKEN, action = "fill") => {
    const cwd = await mkdtemp(join(tmpdir(), "orrery-credential-"));
    cleanup.push(() => rm(cwd, { recursive: true, force: true }));
    return spawnGit({
      args: ["credential", action],
      cwd,
      env: credentialEnv(publisherGitEnv(remote), remote),
      timeoutMs: 30_000,
      input: `${request}\n\n`,
      ...(credential === null ? {} : { credential }),
    });
  };

  it("answers a get for exactly the remote's protocol, host and path, and git's output is scrubbed", async () => {
    const answered = await fill("protocol=https\nhost=github.test\npath=acme/widgets.git");
    expect(answered.code).toBe(0);
    expect(answered.stdout).toContain("username=x-access-token\npassword=[redacted]\n");
    expect(answered.stdout + answered.stderr).not.toContain(TOKEN);
  });

  it("answers nothing for another host, path or protocol, or with no token on its pipe", async () => {
    for (const request of [
      "protocol=https\nhost=evil.test\npath=acme/widgets.git",
      "protocol=https\nhost=github.test\npath=acme/other.git",
      "protocol=http\nhost=github.test\npath=acme/widgets.git",
      "protocol=https\nhost=github.test",
    ]) {
      const refused = await fill(request);
      expect(refused.code).not.toBe(0);
      expect(refused.stdout).not.toContain("password=");
    }
    const none = await fill("protocol=https\nhost=github.test\npath=acme/widgets.git", null);
    expect(none.stdout).not.toContain("password=");
  });

  it("keeps nothing: approve and reject store or erase nowhere, and the config names only the helper", async () => {
    for (const action of ["approve", "reject"]) {
      const result = await fill(
        `protocol=https\nhost=github.test\npath=acme/widgets.git\nusername=x\npassword=${TOKEN}`,
        TOKEN,
        action,
      );
      expect(result.code).toBe(0);
    }
    const env = credentialEnv(publisherGitEnv(remote), remote);
    const helpers = Object.keys(env)
      .filter((k) => k.startsWith("GIT_CONFIG_KEY_") && env[k] === "credential.helper")
      .map((k) => env[k.replace("KEY", "VALUE")]);
    // Reset first (no stored helper is consulted), then the inline helper alone.
    expect(helpers).toHaveLength(2);
    expect(helpers[0]).toBe("");
    expect(helpers[1]).toMatch(/^!f\(\)/);
    expect(env).toMatchObject({
      ORRERY_PUBLISH_PROTOCOL: "https",
      ORRERY_PUBLISH_HOST: "github.test",
      ORRERY_PUBLISH_PATH: "acme/widgets.git",
      HOME: expect.any(String),
      GIT_CONFIG_GLOBAL: expect.any(String),
      GIT_CONFIG_NOSYSTEM: "1",
    });
  });
});
