import { fork } from "node:child_process";
import { fileURLToPath } from "node:url";
/**
 * The credential lifecycle - issue, verify, expire, rotate, revoke - on disk the way the
 * daemon and a CLI beside it share it, and the local bootstrap path a same-user client uses.
 */
import { mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  CredentialError,
  CredentialStore,
  FileAuditSink,
  bootstrapLocalOwner,
  newCredentialId,
  openAuthDirectory,
  parseToken,
  readLocalToken,
  writePrivateFile,
  type CredentialRecord,
  type IssueGuard,
} from "../src/auth/index.js";
import { withFileLock } from "@orrery/store";
import { childBundle } from "@orrery/testing/child-bundle";

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-auth-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const mode = async (file: string) => (await stat(file)).mode & 0o777;

const writerSource = fileURLToPath(new URL("./auth-credential-writer.ts", import.meta.url));

function writer(file: string, operation: string, id = "", release = "", tokenFile = "") {
  // Every writer is still its own fresh process. Under the test runner it starts from the run's
  // prebuilt bundle with plain node; transpiling the sources through tsx cost about a second a start.
  const bundle = childBundle("auth-credential-writer", { entries: { writer: writerSource } })?.writer;
  const child = fork(bundle ?? writerSource, [file, operation, id, release, tokenFile], {
    execArgv: bundle ? [] : ["--import", "tsx"],
    silent: true,
  });
  const messages: { kind: string; message?: string }[] = [];
  const waiters = new Set<() => void>();
  child.on("message", (message: { kind: string; message?: string }) => {
    messages.push(message);
    for (const wake of waiters) wake();
  });
  const exited = new Promise<number | null>((resolve) => child.on("exit", resolve));
  return {
    child,
    messages,
    exited,
    wait: async (kind: string) => {
      while (!messages.some((m) => m.kind === kind)) {
        await new Promise<void>((resolve) => {
          const wake = () => {
            waiters.delete(wake);
            resolve();
          };
          waiters.add(wake);
        });
      }
    },
  };
}

describe("CredentialStore", () => {
  it("keeps only a hash of the secret, owner-readable", async () => {
    const file = join(dir, "credentials.json");
    const store = new CredentialStore({ file });
    const { token, credential } = await store.issue({ principal: "ci", preset: "client", label: "nightly bot" });
    const { secret } = parseToken(token)!;
    const text = await readFile(file, "utf8");
    expect(text).not.toContain(secret);
    expect(text).toContain(credential.id);
    expect(await mode(file)).toBe(0o600);
    expect(store.list()[0]).not.toHaveProperty("secretSha256");
    expect(store.authenticate(token)).toMatchObject({ ok: true, principal: { id: "ci", credentialId: credential.id } });
  });

  it("classifies each failure for the audit log", async () => {
    let now = 1_000_000;
    const store = new CredentialStore({ now: () => new Date(now) });
    const live = await store.issue({ principal: "a", preset: "viewer", ttlMs: 1000 });
    const { id } = parseToken(live.token)!;
    expect(store.authenticate("orca1.short").ok).toBe(false);
    expect(store.authenticate("orca1.short")).toMatchObject({ reason: "malformed" });
    expect(store.authenticate(`orca1.${"z".repeat(12)}.${"z".repeat(43)}`)).toMatchObject({ reason: "unknown" });
    expect(store.authenticate(`orca1.${id}.${"z".repeat(43)}`)).toMatchObject({ reason: "mismatch" });
    now += 2000;
    expect(store.authenticate(live.token)).toMatchObject({ reason: "expired", credentialId: id });
    const other = await store.issue({ principal: "b", preset: "viewer" });
    await store.revoke(other.credential.id);
    expect(store.authenticate(other.token)).toMatchObject({ reason: "revoked" });
    expect(await store.revoke(other.credential.id)).toBe(false);
  });

  it("sees another process's revocation and rotation without a restart", async () => {
    const file = join(dir, "credentials.json");
    const daemon = new CredentialStore({ file });
    const cli = () => new CredentialStore({ file });
    const issued = await cli().issue({ principal: "ci", preset: "client" });
    expect(daemon.authenticate(issued.token).ok).toBe(true);
    const rotated = await cli().rotate(issued.credential.id);
    expect(daemon.authenticate(issued.token)).toMatchObject({ ok: false, reason: "revoked" });
    expect(daemon.authenticate(rotated.token)).toMatchObject({ ok: true, principal: { id: "ci" } });
    expect(daemon.current(rotated.credential.id).ok).toBe(true);
  });

  it.each(["issue", "rotate", "bootstrap"])(
    "serializes a paused %s snapshot with another process's revocation",
    async (operation) => {
      const file = join(dir, "credentials.json");
      const store = new CredentialStore({ file });
      const old = await store.issue({ principal: "old", preset: "client" });
      const rotate = await store.issue({ principal: "rotate", preset: "client" });
      const release = join(dir, "release");
      const tokenFile = join(dir, "local.token");
      const b = writer(file, operation, rotate.credential.id, release, tokenFile);
      let a: ReturnType<typeof writer> | undefined;
      try {
        await b.wait("snapshot");
        a = writer(file, "revoke", old.credential.id);
        await a.wait("attempt");
        // B owns the lock; A must remain pending until B publishes and releases it.
        await new Promise((resolve) => setTimeout(resolve, 100));
        expect(a.messages.some((m) => m.kind === "done")).toBe(false);
        await writeFile(release, "go");
        expect(await b.exited).toBe(0);
        expect(await a.exited).toBe(0);
        expect(store.authenticate(old.token)).toMatchObject({ ok: false, reason: "revoked" });
        if (operation === "rotate")
          expect(store.authenticate(rotate.token)).toMatchObject({ ok: false, reason: "revoked" });
        if (operation === "bootstrap") expect(store.authenticate(readLocalToken(tokenFile)!).ok).toBe(true);
        expect(store.list().filter((c) => !c.revokedAt)).toHaveLength(operation === "rotate" ? 1 : 2);
      } finally {
        b.child.kill();
        a?.child.kill();
      }
    },
    20_000,
  );

  it("serializes competing bootstraps including publication of the matching token", async () => {
    const file = join(dir, "credentials.json");
    const tokenFile = join(dir, "local.token");
    const release = join(dir, "release");
    const first = writer(file, "bootstrap", "", release, tokenFile);
    let second: ReturnType<typeof writer> | undefined;
    try {
      await first.wait("snapshot");
      second = writer(file, "bootstrap", "", "", tokenFile);
      await second.wait("attempt");
      await writeFile(release, "go");
      expect(await first.exited).toBe(0);
      expect(await second.exited).toBe(0);
      const store = new CredentialStore({ file });
      expect(store.list().filter((c) => c.bootstrap && !c.revokedAt)).toHaveLength(1);
      expect(store.authenticate(readLocalToken(tokenFile)!).ok).toBe(true);
    } finally {
      first.child.kill();
      second?.child.kill();
    }
  }, 20_000);

  it("fails closed on a damaged file, and refuses to start on one", async () => {
    const file = join(dir, "credentials.json");
    const store = new CredentialStore({ file });
    const { token } = await store.issue({ principal: "ci", preset: "client" });
    await writeFile(file, "{ not json");
    expect(store.authenticate(token)).toMatchObject({ ok: false, reason: "unavailable" });
    expect(() => new CredentialStore({ file })).toThrow(CredentialError);
  });

  describe("issue's guard", () => {
    /** Rewrite one record in the file directly, as a writer holding the lock would. */
    async function edit(file: string, id: string, change: (r: CredentialRecord) => CredentialRecord) {
      const parsed = JSON.parse(await readFile(file, "utf8")) as { version: 1; credentials: CredentialRecord[] };
      parsed.credentials = parsed.credentials.map((r) => (r.id === id ? change(r) : r));
      writePrivateFile(file, JSON.stringify(parsed, null, 2));
    }
    /** A guard that requires `id` to be live, and ends the issued credential no later than it. */
    const within =
      (id: string): IssueGuard =>
      (held, opts) => {
        const check = held.current(id);
        if (!check.ok) throw new CredentialError(`issuer ${check.reason}`);
        const end = check.principal.expiresAt;
        return end && (!opts.expiresAt || Date.parse(end) < opts.expiresAt.getTime())
          ? { ...opts, expiresAt: new Date(end) }
          : opts;
      };

    it("judges the file as reloaded under the lock: refused, nothing is written", async () => {
      const file = join(dir, "credentials.json");
      const store = new CredentialStore({ file });
      const issuer = (await store.issue({ principal: "issuer", preset: "owner" })).credential;
      const before = await readFile(file, "utf8");
      let issuing: Promise<unknown> | undefined;
      let edited = "";
      // Hold the store's lock, start the issue (it waits for the lock), and revoke the issuer
      // in the file meanwhile: the guard runs only after this callback returns.
      await withFileLock(`${file}.lock`, async () => {
        issuing = store.issue({ principal: "minted", preset: "viewer" }, within(issuer.id));
        issuing.catch(() => undefined);
        await edit(file, issuer.id, (r) => ({ ...r, revokedAt: new Date().toISOString() }));
        edited = await readFile(file, "utf8");
      });
      await expect(issuing).rejects.toThrow("issuer revoked");
      expect(edited).not.toBe(before);
      expect(await readFile(file, "utf8")).toBe(edited);
      expect(store.list().map((c) => c.principal)).toEqual(["issuer"]);
    });

    it("issues with the options it returns, from the record as reloaded", async () => {
      const file = join(dir, "credentials.json");
      const store = new CredentialStore({ file });
      const far = new Date(Date.now() + 30 * 86_400_000);
      const near = new Date(Date.now() + 86_400_000);
      const issuer = (await store.issue({ principal: "issuer", preset: "owner", expiresAt: far })).credential;
      let issuing: Promise<{ credential: { expiresAt?: string | undefined } }> | undefined;
      await withFileLock(`${file}.lock`, async () => {
        issuing = store.issue({ principal: "minted", preset: "viewer", expiresAt: far }, within(issuer.id));
        // Shortened while the issue waits: the issued credential ends with it.
        await edit(file, issuer.id, (r) => ({ ...r, expiresAt: near.toISOString() }));
      });
      const { credential } = await issuing!;
      expect(credential.expiresAt).toBe(near.toISOString());
      const reread = new CredentialStore({ file }).list().find((c) => c.principal === "minted");
      expect(reread?.expiresAt).toBe(near.toISOString());
    });

    it("refuses in memory too, writing nothing", async () => {
      const store = new CredentialStore();
      await expect(
        store.issue({ principal: "minted", preset: "viewer" }, () => {
          throw new CredentialError("no");
        }),
      ).rejects.toThrow("no");
      expect(store.list()).toEqual([]);
    });
  });

  it("issues ids that never start with a dash, so they work as command-line arguments", () => {
    // One draw in 64 starts with `-`; 4,000 draws all but guarantee the old generator would show one.
    for (let i = 0; i < 4_000; i++) expect(newCredentialId()).toMatch(/^[A-Za-z0-9_][A-Za-z0-9_-]{11}$/);
  });

  it("refuses a principal name it could not log safely", async () => {
    await expect(new CredentialStore().issue({ principal: "a b\n", preset: "viewer" })).rejects.toThrow(
      CredentialError,
    );
  });
});

describe("the local bootstrap", () => {
  it("writes one live owner token for same-user clients, and rotates it on every start", async () => {
    const first = openAuthDirectory(join(dir, "auth"));
    await bootstrapLocalOwner(first);
    const token = readLocalToken(first.tokenFile)!;
    expect(token).toBeDefined();
    expect(await mode(first.tokenFile)).toBe(0o600);
    expect(await mode(join(dir, "auth"))).toBe(0o700);
    expect(await readFile(join(dir, "auth", ".gitignore"), "utf8")).toBe("*\n");
    expect(first.credentials.authenticate(token)).toMatchObject({ ok: true, principal: { id: "local-owner" } });

    const second = openAuthDirectory(join(dir, "auth"));
    await bootstrapLocalOwner(second);
    expect(second.credentials.authenticate(token)).toMatchObject({ ok: false, reason: "revoked" });
    expect(second.credentials.authenticate(readLocalToken(second.tokenFile)!).ok).toBe(true);
    expect(second.credentials.list().filter((c) => c.bootstrap && !c.revokedAt)).toHaveLength(1);
  });

  it("names the credential that took a replaced one's place, never one somebody revoked (#2675)", async () => {
    const opened = openAuthDirectory(join(dir, "auth"));
    const { credentialId: first } = await bootstrapLocalOwner(opened);
    const other = await opened.credentials.issue({ principal: "ci", preset: "viewer" });
    const { credentialId: second } = await bootstrapLocalOwner(opened);
    const { credentialId: third } = await bootstrapLocalOwner(openAuthDirectory(join(dir, "auth")));
    // Any number of starts later, and only an id: the old credential stays revoked.
    expect(opened.credentials.carriedOn(first)).toBe(third);
    expect(opened.credentials.carriedOn(second)).toBe(third);
    expect(opened.credentials.carriedOn(third)).toBe(third);
    expect(opened.credentials.current(first)).toMatchObject({ ok: false, reason: "revoked" });
    // Another credential stands for itself, rotated or not, and so does an id it does not hold.
    const rotated = await opened.credentials.rotate(other.credential.id);
    expect(opened.credentials.carriedOn(other.credential.id)).toBe(other.credential.id);
    expect(opened.credentials.carriedOn(rotated.credential.id)).toBe(rotated.credential.id);
    expect(opened.credentials.carriedOn("unknown-id-0")).toBe("unknown-id-0");
    // Revoked on purpose, or rotated by hand, it ends the line: the next start takes no one's place.
    expect(await opened.credentials.revoke(third)).toBe(true);
    const { credentialId: fourth } = await bootstrapLocalOwner(opened);
    expect(opened.credentials.carriedOn(first)).toBe(third);
    expect(opened.credentials.current(opened.credentials.carriedOn(first)).ok).toBe(false);
    await opened.credentials.rotate(fourth);
    await bootstrapLocalOwner(opened);
    expect(opened.credentials.carriedOn(fourth)).toBe(fourth);
  });

  it("carries nothing on from a replaced credential that somebody revokes by name (#2675)", async () => {
    const { credentials, ...opened } = openAuthDirectory(join(dir, "auth"));
    const start = async () => (await bootstrapLocalOwner({ credentials, ...opened })).credentialId;
    const [first, second, third] = [await start(), await start(), await start()];
    const revokedAt = () => credentials.list().find((c) => c.id === first)?.revokedAt;
    const before = revokedAt();
    expect(await credentials.revoke(first)).toBe(true);
    expect(credentials.carriedOn(first)).toBe(first);
    expect(revokedAt()).toBe(before);
    // What was granted under the ones after it, and the one in use, are as they were.
    expect(credentials.carriedOn(second)).toBe(third);
    expect(credentials.current(third).ok).toBe(true);
    // There is nothing left to revoke, and another process reads the same.
    expect(await credentials.revoke(first)).toBe(false);
    expect(openAuthDirectory(join(dir, "auth")).credentials.carriedOn(first)).toBe(first);
    const fourth = await start();
    expect([first, second, third].map((id) => credentials.carriedOn(id))).toEqual([first, fourth, fourth]);
  });

  it("reads nothing from a file that does not hold a token", async () => {
    const file = join(dir, "token");
    expect(readLocalToken(file)).toBeUndefined();
    await writeFile(file, "hello\n");
    expect(readLocalToken(file)).toBeUndefined();
  });

  it("creates an owner-only audit log up front", async () => {
    const file = join(dir, "audit.jsonl");
    const sink = new FileAuditSink(file);
    sink.record({ at: "t", event: "authn.denied", transport: "http", outcome: "denied", reason: "missing" });
    await sink.flush();
    expect(await mode(file)).toBe(0o600);
    expect(JSON.parse((await readFile(file, "utf8")).trim())).toMatchObject({ reason: "missing" });
  });
});
