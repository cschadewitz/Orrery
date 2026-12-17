/**
 * The feedback git publisher (#1852, design 9.4) against a real bare remote: an exact-lease push
 * that is never forced, the token only in the child's environment, and reconciliation by object
 * identity after a moved branch, a lost acknowledgement, a crash before the push, a duplicate
 * publication and a withdrawn credential.
 */
import { execFile } from "node:child_process";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterEach, describe, expect, it } from "vitest";
import {
  EffectOutbox,
  FeedbackEffectRecordSchema,
  InMemoryDurableInbox,
  type FeedbackEffectOutbox,
} from "@orrery/store";
import { GitPublisher, publisherGitEnv, type GitRunner } from "../src/triggers/publish/git-publisher.js";
import {
  commitIn,
  grantedAuthority,
  publishFixture,
  pushIntent,
  pushTarget,
  spyGit,
  type PublishFixture,
} from "./feedback-git-publisher-fixture.js";

const exec = promisify(execFile);
const cleanup: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
});

async function setUp(git?: GitRunner) {
  const f = await publishFixture();
  cleanup.push(() => f.remote.close());
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-publisher-"));
  cleanup.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const outbox: FeedbackEffectOutbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
  const publisher = new GitPublisher({ outbox, outboxId: "github-42", scratchRoot, ...(git ? { git } : {}) });
  const target = pushTarget(f.remote.url, f.objectsDir);
  return { f, outbox, publisher, target, scratchRoot };
}
const headOf = (f: PublishFixture) => f.remote.head("feature");

describe("feedback git publisher", () => {
  it("pushes the candidate with an exact lease, once; a duplicate publication runs no git", async () => {
    const spy = spyGit();
    const { f, outbox, publisher, target, scratchRoot } = await setUp(spy.git);
    const result = await publisher.publish(f.intent, target);
    expect(result).toMatchObject({ state: "success", outcome: { outcome: "success", remoteHead: f.candidate } });
    expect(await headOf(f)).toBe(f.candidate);
    const push = spy.calls.find((c) => c.args[0] === "push")!;
    // The lease: the scratch repository's tracking ref names exactly the expected head.
    const pins = spy.calls.filter((c) => c.args[0] === "update-ref").map((c) => c.input);
    expect(pins).toContain(`update refs/remotes/origin/feature ${f.head}\n`);
    expect(pins).toContain(`update refs/publisher/candidate ${f.candidate}\n`);
    expect(push.args).toContain("--force-with-lease");
    expect(push.args.slice(-2)).toEqual(["--", "origin"]);
    expect(push.args.some((a) => a === "--force" || a === "-f" || a.startsWith("+"))).toBe(false);
    expect(Object.values(push.env)).toContain("refs/publisher/candidate:refs/heads/feature");
    // No caller value is ever on argv: not the remote, the ref or an object id.
    for (const value of [f.remote.url, f.head, f.candidate, "refs/heads/feature", scratchRoot])
      expect(spy.calls.some((c) => c.args.some((a) => a.includes(value)))).toBe(false);
    expect(Object.values(push.env)).toContain(f.remote.url);

    const before = spy.calls.length;
    expect(await publisher.publish({ ...f.intent, createdAt: "2026-12-11T00:00:00.000Z" }, target)).toEqual(result);
    expect(spy.calls.length).toBe(before);
    expect((await outbox.list("github-42")).map((v) => v.state)).toEqual(["success"]);
    expect(await readdir(scratchRoot)).toEqual([]);
  });

  it("hands the token to git only in the child's environment, read once at the moment of use", async () => {
    const spy = spyGit();
    const { f, publisher, target } = await setUp(spy.git);
    const token = "ghp_publisherTokenValue123";
    let reads = 0;
    await publisher.publish(f.intent, {
      ...target,
      credential: async () => {
        reads++;
        return token;
      },
    });
    expect(reads).toBe(1);
    const header = `Authorization: Basic ${Buffer.from(`x-access-token:${token}`).toString("base64")}`;
    const network = spy.calls.filter((c) => c.args[0] === "push" || c.args[0] === "ls-remote");
    expect(network.length).toBeGreaterThan(0);
    for (const call of spy.calls) {
      expect(call.args.join(" ")).not.toContain(token);
      expect(call.args.join(" ")).not.toContain(header.slice(-20));
      expect(call.env).toMatchObject({ GIT_CONFIG_NOSYSTEM: "1", GIT_TERMINAL_PROMPT: "0" });
    }
    for (const call of network) expect(Object.values(call.env)).toContain(header);
  });

  it("runs git with no system or global config, helpers, hooks or prompts", () => {
    const env = publisherGitEnv("t0ken");
    const config = Object.fromEntries(
      Array.from({ length: Number(env.GIT_CONFIG_COUNT) }, (_, i) => [
        env[`GIT_CONFIG_KEY_${i}`],
        env[`GIT_CONFIG_VALUE_${i}`],
      ]),
    );
    expect(config).toMatchObject({
      "credential.helper": "",
      "core.fsmonitor": "false",
      "http.followRedirects": "false",
    });
    expect(config["core.hooksPath"]).toBeDefined();
    expect(env).not.toHaveProperty("SSH_ASKPASS");
    expect(env).not.toHaveProperty("GIT_ASKPASS");
    expect(() => publisherGitEnv("two\nlines")).toThrow();
  });

  it("refuses a remote URL that carries credentials or another transport, recording nothing", async () => {
    const { f, outbox, publisher } = await setUp();
    for (const remoteUrl of ["https://user:pw@github.test/o/r.git", "ssh://git@github.test/o/r.git", "not a url"])
      await expect(publisher.publish(f.intent, pushTarget(remoteUrl, f.objectsDir))).rejects.toMatchObject({
        code: "CONFIG_INVALID",
      });
    expect(await outbox.list("github-42")).toEqual([]);
  });

  it("refuses an intent whose values could read as git options, running no git", async () => {
    const spy = spyGit();
    const { f, outbox, publisher, target } = await setUp(spy.git);
    for (const bad of [
      { ...f.intent, ref: "--upload-pack=touch /tmp/x" },
      { ...f.intent, candidate: "--exec=x" },
      { ...f.intent, expectedHead: "HEAD" },
      { ...f.intent, ref: "refs/tags/v1" },
    ])
      await expect(publisher.publish(bad, target)).rejects.toMatchObject({ code: "INBOX_INVALID" });
    await expect(publisher.publish(f.intent, pushTarget("--upload-pack=x", f.objectsDir))).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    expect(spy.calls).toEqual([]);
    expect(await outbox.list("github-42")).toEqual([]);
  });

  it("never overwrites a branch that moved: the lease refuses and the effect fails head-moved", async () => {
    const spy = spyGit({
      before: async (sub) => {
        // Another pusher moves the branch between the intent and the push.
        if (sub === "push") moved = await f.remote.commit("feature", { "other.txt": "theirs\n" });
      },
    });
    let moved = "";
    const { f, publisher, target } = await setUp(spy.git);
    const result = await publisher.publish(f.intent, target);
    expect(result).toMatchObject({ state: "failed", outcome: { reason: "head-moved" } });
    expect(await headOf(f)).toBe(moved);
  });

  it("holds a candidate that is not a fast-forward of the expected head, pushing nothing", async () => {
    const spy = spyGit();
    const { f, publisher, target } = await setUp(spy.git);
    const sideways = await commitIn(f.remote, f.clone, f.remote.seed, "side.txt");
    const result = await publisher.publish(pushIntent(f.head, sideways), target);
    expect(result).toMatchObject({ state: "held", outcome: { reason: "candidate-mismatch" } });
    expect(spy.count("push")).toBe(0);
    expect(await headOf(f)).toBe(f.head);
    // A candidate the source does not hold is held the same way.
    const missing = await publisher.publish(pushIntent(f.head, "e".repeat(40), "push-2"), target);
    expect(missing).toMatchObject({ state: "held", outcome: { reason: "candidate-mismatch" } });
  });

  it("settles a push whose acknowledgement was lost by reading the remote ref", async () => {
    const spy = spyGit({ after: (sub) => (sub === "push" ? 128 : undefined) });
    const { f, publisher, target } = await setUp(spy.git);
    const result = await publisher.publish(f.intent, target);
    expect(result).toMatchObject({ state: "success", outcome: { remoteHead: f.candidate } });
    expect(spy.count("push")).toBe(1);
  });

  it("stays uncertain when the remote cannot be read, and settles on a later reconcile", async () => {
    let failReads = true;
    const spy = spyGit({
      before: (sub) => {
        if (sub === "push" && failReads) throw new Error("connection reset");
      },
      after: (sub) => (sub === "ls-remote" && failReads ? 128 : undefined),
    });
    const { f, outbox, publisher, target } = await setUp(async (call) => {
      try {
        return await spy.git(call);
      } catch {
        return { code: null, stdout: "", raw: Buffer.alloc(0), truncated: false, stderr: "", timedOut: true };
      }
    });
    expect(await publisher.publish(f.intent, target)).toMatchObject({
      state: "uncertain",
      outcome: { reason: "effect-uncertain" },
    });
    expect(await outbox.list("github-42", { open: true })).toHaveLength(1);
    // The remote is reachable again and still names the expected head: not applied, pushed now.
    failReads = false;
    expect(await publisher.reconcile(f.intent, target)).toMatchObject({ state: "success" });
    expect(await headOf(f)).toBe(f.candidate);
    expect(await outbox.get("github-42", "push-1")).toMatchObject({
      state: "success",
      uncertain: { outcome: "uncertain" },
    });
  });

  it("reconciles a pending intent (a crash before the push) by pushing it", async () => {
    const spy = spyGit();
    const { f, outbox, publisher, target } = await setUp(spy.git);
    await outbox.recordIntent("github-42", f.intent);
    expect(await publisher.reconcile(f.intent, target)).toMatchObject({ state: "success" });
    expect(spy.count("push")).toBe(1);
    expect(await headOf(f)).toBe(f.candidate);
  });

  it("counts a candidate someone already built on as pushed, and a branch that left it as moved", async () => {
    const spy = spyGit();
    const { f, outbox, publisher, target } = await setUp(spy.git);
    // The push landed (its outcome was never recorded), then someone pushed on top of it.
    await outbox.recordIntent("github-42", f.intent);
    await exec("git", ["push", "-q", f.remote.url, `${f.candidate}:refs/heads/feature`], {
      cwd: f.clone,
      env: f.remote.env,
    });
    const onTop = await f.remote.commit("feature", { "more.txt": "more\n" });
    expect(await publisher.reconcile(f.intent, target)).toMatchObject({
      state: "success",
      outcome: { remoteHead: onTop },
    });
    expect(spy.count("push")).toBe(0);

    // Another effect whose branch was reset elsewhere: never overwritten.
    const second = pushIntent(f.head, await commitIn(f.remote, f.clone, f.head, "again.txt"), "push-2");
    await outbox.recordIntent("github-42", second);
    expect(await publisher.reconcile(second, target)).toMatchObject({
      state: "failed",
      outcome: { reason: "head-moved" },
    });
    expect(await headOf(f)).toBe(onTop);
  });

  it("fails head-moved when the branch is gone, and never recreates it", async () => {
    const { f, outbox, publisher, target } = await setUp();
    await outbox.recordIntent("github-42", f.intent);
    await exec("git", ["update-ref", "-d", "refs/heads/feature"], { cwd: f.remote.dir, env: f.remote.env });
    expect(await publisher.reconcile(f.intent, target)).toMatchObject({
      state: "failed",
      outcome: { reason: "head-moved" },
    });
    expect(await headOf(f)).toBeUndefined();
  });

  it("records nothing and pushes nothing when the credential was withdrawn", async () => {
    const spy = spyGit();
    const { f, outbox, publisher, target } = await setUp(spy.git);
    await expect(
      publisher.publish(f.intent, {
        ...target,
        credential: () => Promise.reject(new Error("secret feedback-publisher is not available")),
      }),
    ).rejects.toThrow(/not available/);
    expect(await outbox.list("github-42")).toEqual([]);
    expect(spy.calls).toEqual([]);
    expect(await headOf(f)).toBe(f.head);
  });

  it("holds a push to a network remote with no credential, contacting nothing (#1852: serve hands git none)", async () => {
    const spy = spyGit();
    const { f, outbox, publisher } = await setUp(spy.git);
    const https = "https://github.test/acme/widgets.git";
    expect(await publisher.publish(f.intent, pushTarget(https, f.objectsDir))).toMatchObject({
      state: "held",
      outcome: { outcome: "held", reason: "publisher-secret-unavailable" },
    });
    expect(spy.calls).toEqual([]);
    expect((await outbox.list("github-42")).map((v) => v.state)).toEqual(["held"]);
    // A resolver that has nothing to give is the same.
    const second = pushIntent(f.head, f.candidate, "push-2");
    expect(
      await publisher.publish(second, { ...pushTarget(https, f.objectsDir), credential: async () => undefined }),
    ).toMatchObject({ state: "held", outcome: { reason: "publisher-secret-unavailable" } });
    expect(spy.calls).toEqual([]);
    expect(await headOf(f)).toBe(f.head);
  });

  it("reads an open push to a network remote with no credential, and never sends it again", async () => {
    // The https remote is reached as the local bare one, so the read is real.
    const https = "https://github.test/acme/widgets.git";
    const spy = spyGit();
    const { f, outbox } = await setUp();
    const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-publisher-"));
    cleanup.push(() => rm(scratchRoot, { recursive: true, force: true }));
    const publisher = new GitPublisher({
      outbox,
      outboxId: "github-42",
      scratchRoot,
      git: (call) =>
        spy.git({
          ...call,
          env: Object.fromEntries(Object.entries(call.env).map(([k, v]) => [k, v === https ? f.remote.url : v])),
        }),
    });
    await outbox.recordIntent("github-42", f.intent);
    const target = pushTarget(https, f.objectsDir);
    expect(await publisher.reconcile(f.intent, target)).toMatchObject({
      state: "pending",
      blocked: "publisher-secret-unavailable",
    });
    expect(spy.count("ls-remote")).toBe(1);
    expect(spy.count("push")).toBe(0);
    expect(await headOf(f)).toBe(f.head);
    // A push that did land is still settled by the read.
    await exec("git", ["push", "-q", f.remote.url, `${f.candidate}:refs/heads/feature`], {
      cwd: f.clone,
      env: f.remote.env,
    });
    expect(await publisher.reconcile(f.intent, target)).toMatchObject({
      state: "success",
      outcome: { remoteHead: f.candidate },
    });
    expect(spy.count("push")).toBe(0);
  });

  describe("authority and lease at the effect boundary", () => {
    it("holds a new intent whose authority names another repository, contacting nothing", async () => {
      const spy = spyGit();
      const { f, outbox, publisher } = await setUp(spy.git);
      const elsewhere = pushTarget(f.remote.url, f.objectsDir, () => ({
        ...grantedAuthority(f.remote.url),
        repositoryId: 43,
      }));
      expect(await publisher.publish(f.intent, elsewhere)).toMatchObject({
        state: "held",
        outcome: { reason: "repository-mismatch" },
      });
      expect(spy.calls).toEqual([]);
      expect(await outbox.get("github-42", "push-1")).toMatchObject({ state: "held" });
      expect(await headOf(f)).toBe(f.head);
    });

    it("holds a new intent under a changed binding revision, a refusal or another ref, pushing nothing", async () => {
      const spy = spyGit();
      const { f, publisher } = await setUp(spy.git);
      const cases = [
        [{ bindingRevision: 2 }, "binding-not-current"],
        [{ refusal: "binding-disabled" as const }, "binding-disabled"],
        [{ ref: "refs/heads/renamed" }, "protected-ref"],
      ] as const;
      for (const [i, [change, reason]] of cases.entries()) {
        const target = pushTarget(f.remote.url, f.objectsDir, () => ({ ...grantedAuthority(f.remote.url), ...change }));
        expect(await publisher.publish(pushIntent(f.head, f.candidate, `push-${i}`), target)).toMatchObject({
          state: "held",
          outcome: { reason },
        });
      }
      expect(spy.count("push")).toBe(0);
      expect(await headOf(f)).toBe(f.head);
    });

    it("rereads the authority right before the push: a change since the first read holds it", async () => {
      const spy = spyGit();
      const { f, publisher } = await setUp(spy.git);
      for (const [i, change] of [{ bindingRevision: 2 }, { remoteUrl: `${f.remote.url}.other` }].entries()) {
        let reads = 0;
        const target = pushTarget(f.remote.url, f.objectsDir, () =>
          ++reads === 1 ? grantedAuthority(f.remote.url) : { ...grantedAuthority(f.remote.url), ...change },
        );
        const result = await publisher.publish(pushIntent(f.head, f.candidate, `push-${i}`), target);
        expect(result).toMatchObject({ state: "held" });
        expect(reads).toBe(2);
      }
      expect(spy.count("push")).toBe(0);
      expect(await headOf(f)).toBe(f.head);
    });

    it("never reads another repository for an open intent, and leaves the effect open", async () => {
      const spy = spyGit();
      const { f, outbox, publisher } = await setUp(spy.git);
      await outbox.recordIntent("github-42", f.intent);
      for (const now of [() => undefined, () => ({ ...grantedAuthority(f.remote.url), repositoryId: 43 })]) {
        const result = await publisher.reconcile(f.intent, pushTarget(f.remote.url, f.objectsDir, now));
        expect(result).toMatchObject({ state: "pending" });
        expect(result.blocked).toMatch(/binding-not-current|repository-mismatch/);
      }
      expect(spy.calls).toEqual([]);
      expect(await outbox.get("github-42", "push-1")).toMatchObject({ state: "pending" });
    });

    it("reconciles an open intent read-only once its binding changed: never pushed again", async () => {
      const spy = spyGit();
      const { f, outbox, publisher } = await setUp(spy.git);
      await outbox.recordIntent("github-42", f.intent);
      await outbox.recordOutcome("github-42", {
        v: 1,
        kind: "push",
        effectId: "push-1",
        outcome: "uncertain",
        reason: "effect-uncertain",
        at: "2026-12-10T00:00:01.000Z",
      });
      const disabled = pushTarget(f.remote.url, f.objectsDir, () => ({
        ...grantedAuthority(f.remote.url),
        bindingRevision: 2,
        refusal: "binding-disabled",
      }));
      // The remote still names the expected head: not applied, and not retried without authority.
      expect(await publisher.reconcile(f.intent, disabled)).toMatchObject({
        state: "uncertain",
        blocked: "binding-disabled",
      });
      expect(spy.count("ls-remote")).toBe(1);
      expect(spy.count("push")).toBe(0);
      // A push that did land is still settled by the read, under any authority that names the repository.
      await exec("git", ["push", "-q", f.remote.url, `${f.candidate}:refs/heads/feature`], {
        cwd: f.clone,
        env: f.remote.env,
      });
      expect(await publisher.reconcile(f.intent, disabled)).toMatchObject({
        state: "success",
        outcome: { remoteHead: f.candidate },
      });
      expect(spy.count("push")).toBe(0);
    });

    it("refuses the push when the outbox fence moved after the intent, leaving it pending", async () => {
      const inbox = new InMemoryDurableInbox(FeedbackEffectRecordSchema);
      const outbox: FeedbackEffectOutbox = new EffectOutbox(inbox);
      const mine = await inbox.acquireFence("github-42", "publisher-a");
      const spy = spyGit({
        before: async (sub) => {
          // Another daemon takes the lease once the intent is durable, before git pushes.
          if (sub === "update-ref" && (await outbox.get("github-42", "push-1")))
            await inbox.acquireFence("github-42", "publisher-b");
        },
      });
      const f = await publishFixture();
      cleanup.push(() => f.remote.close());
      const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-publisher-"));
      cleanup.push(() => rm(scratchRoot, { recursive: true, force: true }));
      const publisher = new GitPublisher({
        outbox,
        outboxId: "github-42",
        scratchRoot,
        git: spy.git,
        writeOptions: () => ({ fence: mine }),
      });
      await expect(publisher.publish(f.intent, pushTarget(f.remote.url, f.objectsDir))).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "fence-stale" },
      });
      expect(spy.count("push")).toBe(0);
      expect(await outbox.get("github-42", "push-1")).toMatchObject({ state: "pending" });
      expect(await headOf(f)).toBe(f.head);
    });

    it("refuses the push when the caller's lease guard fails at the boundary", async () => {
      let leased = true;
      const spy = spyGit({
        before: (sub) => {
          if (sub === "update-ref") leased = spy.calls.filter((c) => c.args[0] === "update-ref").length < 3;
        },
      });
      const f = await publishFixture();
      cleanup.push(() => f.remote.close());
      const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-publisher-"));
      cleanup.push(() => rm(scratchRoot, { recursive: true, force: true }));
      const outbox: FeedbackEffectOutbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
      const publisher = new GitPublisher({
        outbox,
        outboxId: "github-42",
        scratchRoot,
        git: spy.git,
        writeOptions: () => ({
          guard: () => {
            if (!leased) throw new Error("publisher lease lost");
          },
        }),
      });
      await expect(publisher.publish(f.intent, pushTarget(f.remote.url, f.objectsDir))).rejects.toThrow(/lease lost/);
      expect(spy.count("push")).toBe(0);
      expect(await outbox.get("github-42", "push-1")).toMatchObject({ state: "pending" });
    });
  });
});
