/**
 * The intake poller (#451; feedback triggers #1852) against the fake GitHub: baseline then enable,
 * one poller per store through the lease and the journal fence, round-robin within a cycle budget,
 * backoff on the provider's guidance, a token refused before any request, saturation, and fail
 * closed on a renamed repository or a lost baseline.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { startFakeGitHub, type FakeGitHub, type FakeRepository, type FakeUser } from "@orrery/testing/fake-github";
import {
  InMemoryIntakePayloadStore,
  InMemoryLeaseStore,
  inMemoryIntakeJournal,
  type IntakeJournal,
  type IntakePayloadStore,
} from "@orrery/store";
import type { FeedbackReasonCode } from "@orrery/core";
import {
  FEEDBACK_INTAKE_LEASE,
  FeedbackIntakePoller,
  GitHubReadClient,
  type FeedbackIntakePollerOptions,
  type IntakeSource,
  type IntakeSources,
} from "@orrery/integrations/github";

const SHA_A = "a".repeat(40);
const MINUTE = 60_000;

class Sources implements IntakeSources {
  readonly bindings = new Map<string, IntakeSource>();
  readonly suspended: [string, FeedbackReasonCode][] = [];
  add(bindingId: string, repo: FakeRepository, reviewerIds: number[], state: IntakeSource["state"] = "enabled") {
    this.bindings.set(bindingId, {
      bindingId,
      revision: 1,
      repositoryId: repo.id,
      repositoryName: `${repo.owner}/${repo.name}`,
      state,
      reviewerIds,
    });
  }
  async list() {
    return [...this.bindings.values()].map((b) => ({ ...b }));
  }
  async enable(source: IntakeSource) {
    const b = this.bindings.get(source.bindingId)!;
    if (b.revision !== source.revision || b.state !== "enrolling") throw new Error("stale");
    this.bindings.set(b.bindingId, { ...b, state: "enabled", revision: b.revision + 1 });
  }
  async suspend(source: IntakeSource, reason: FeedbackReasonCode) {
    const b = this.bindings.get(source.bindingId)!;
    this.bindings.set(b.bindingId, { ...b, state: "suspended", revision: b.revision + 1 });
    this.suspended.push([b.bindingId, reason]);
  }
}

let gh: FakeGitHub;
let reviewer: FakeUser;
let repos: FakeRepository[];
let journal: IntakeJournal;
let payloads: IntakePayloadStore;
let leases: InMemoryLeaseStore;
let sources: Sources;
const pollers: FeedbackIntakePoller[] = [];

beforeEach(async () => {
  gh = await startFakeGitHub();
  const owner = gh.addUser("octo");
  reviewer = gh.addUser("cal");
  repos = ["one", "two", "three"].map((name) => gh.addRepository("octo", name));
  gh.addToken("t-source", owner.id, { write: false });
  journal = inMemoryIntakeJournal();
  payloads = new InMemoryIntakePayloadStore();
  leases = new InMemoryLeaseStore({ now: () => gh.now(), isoNow: () => new Date(gh.now()).toISOString() });
  sources = new Sources();
});
afterEach(async () => {
  for (const p of pollers.splice(0)) await p.close();
  await gh.close();
});

const poller = (holder = "daemon-a", extra: Partial<FeedbackIntakePollerOptions> = {}) => {
  const p = new FeedbackIntakePoller({
    sources,
    journal,
    payloads,
    leases,
    holder,
    token: async () => async () => "t-source",
    reader: (_source, token, etags) => new GitHubReadClient({ baseUrl: gh.url, token, etags, now: () => gh.now() }),
    route: () => () => ({ decision: "accept" }),
    now: () => gh.now(),
    random: () => 0.5,
    ...extra,
  });
  pollers.push(p);
  return p;
};
const review = (repo: FakeRepository, number: number, body: string) =>
  gh.submitReview(repo.id, number, { userId: reviewer.id, state: "COMMENTED", body });
const states = async (repo: FakeRepository) => (await journal.events(repo.id)).map((e) => e.event.state);
const healthOf = (p: FeedbackIntakePoller, bindingId: string) => p.health().find((h) => h.bindingId === bindingId);

describe("FeedbackIntakePoller", () => {
  it("takes the baseline of an enrolling binding, enables it, then journals what comes after", async () => {
    const [repo] = repos as [FakeRepository];
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    review(repo, pr.number, "before");
    sources.add("b1", repo, [reviewer.id], "enrolling");
    const p = poller();
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    expect(sources.bindings.get("b1")).toMatchObject({ state: "enabled", revision: 2 });
    expect(await states(repo)).toEqual(["baseline"]);
    expect(healthOf(p, "b1")).toMatchObject({ state: "ok", failures: 0, counts: { baselined: 1 } });

    review(repo, pr.number, "after");
    expect(await p.tick()).toEqual({ status: "ran", scanned: [] }); // not due yet
    gh.advanceClock(MINUTE);
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    expect(await states(repo)).toEqual(["baseline", "accepted"]);
    expect(healthOf(p, "b1")).toMatchObject({
      state: "ok",
      lastCompleteAt: new Date(gh.now()).toISOString(),
      nextScanAt: new Date(gh.now() + MINUTE).toISOString(),
    });
  });

  it("does not grow a quiet source's journal, however long it is polled (#2256)", async () => {
    const [repo] = repos as [FakeRepository];
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    review(repo, pr.number, "before");
    sources.add("b1", repo, [reviewer.id], "enrolling");
    const p = poller();
    await p.tick();
    gh.advanceClock(MINUTE);
    await p.tick();
    const { observations, generation } = await journal.state(repo.id);
    expect(generation).toBe(1);
    for (let i = 0; i < 20; i++) {
      gh.advanceClock(MINUTE);
      expect(await p.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    }
    // Every scan was complete and says so in the health; none wrote a checkpoint.
    expect(healthOf(p, "b1")).toMatchObject({ state: "ok", lastCompleteAt: new Date(gh.now()).toISOString() });
    // (The test's clock outruns the lease's heartbeat, so a new tenure's fence may be there.)
    expect(await journal.state(repo.id)).toMatchObject({ observations, generation });
    // A review after them is still journaled.
    review(repo, pr.number, "after");
    gh.advanceClock(MINUTE);
    await p.tick();
    expect(await states(repo)).toEqual(["baseline", "accepted"]);
  });

  it("lets one poller per store run; one that lost the lease is refused at the journal and stands by", async () => {
    const [repo] = repos as [FakeRepository];
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    sources.add("b1", repo, [reviewer.id], "enrolling");
    const a = poller("daemon-a");
    const b = poller("daemon-b");
    expect((await a.tick()).status).toBe("ran");
    expect(await b.tick()).toEqual({ status: "standby" });

    // The lease is taken from a (an operator broke it, or it lapsed) and b takes it and the fence.
    await leases.forceRelease(FEEDBACK_INTAKE_LEASE);
    gh.advanceClock(MINUTE);
    expect(await b.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    review(repo, pr.number, "new");
    gh.advanceClock(MINUTE);
    // a still believes it holds the lease until its next heartbeat; the journal refuses its write.
    expect(await a.tick()).toEqual({ status: "standby" });
    expect(await states(repo)).toEqual([]);
    expect(await b.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    expect(await states(repo)).toEqual(["accepted"]);
    expect((await leases.get(FEEDBACK_INTAKE_LEASE))?.holder).toBe("daemon-b");
  });

  it("keeps a worker whose tenure ended during a delayed token lookup from fencing or committing", async () => {
    const [repo] = repos as [FakeRepository];
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    review(repo, pr.number, "before");
    sources.add("b1", repo, [reviewer.id], "enrolling");
    // a's token lookup waits; meanwhile its lease is broken and b takes over.
    let release!: () => void;
    const lookup = new Promise<void>((resolve) => (release = resolve));
    let reached!: () => void;
    const waiting = new Promise<void>((resolve) => (reached = resolve));
    const aRequests: string[] = [];
    const a = poller("daemon-a", {
      token: async () => {
        reached();
        await lookup;
        return async () => "t-source";
      },
      reader: (_source, token, etags) =>
        new GitHubReadClient({
          baseUrl: gh.url,
          etags,
          now: () => gh.now(),
          token: async (use) => {
            aRequests.push(use.url);
            return token(use);
          },
        }),
    });
    const b = poller("daemon-b");
    const aTick = a.tick();
    await waiting;
    await leases.forceRelease(FEEDBACK_INTAKE_LEASE);
    expect(await b.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    expect(sources.bindings.get("b1")).toMatchObject({ state: "enabled", revision: 2 });
    const bFence = (await journal.state(repo.id)).fence;
    expect(bFence?.holder).toBe("daemon-b");
    const before = await journal.state(repo.id);

    // a resumes with a stale tenure: it takes no fence, sends nothing, writes nothing, commits nothing.
    release();
    expect(await aTick).toEqual({ status: "standby" });
    expect(aRequests).toEqual([]);
    expect(await journal.state(repo.id)).toEqual(before);
    expect(sources.bindings.get("b1")).toMatchObject({ state: "enabled", revision: 2 });
    expect((await leases.get(FEEDBACK_INTAKE_LEASE))?.holder).toBe("daemon-b");
    // b goes on with its fence.
    review(repo, pr.number, "after");
    gh.advanceClock(MINUTE);
    expect(await b.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    expect(await states(repo)).toEqual(["baseline", "accepted"]);
  });

  it("aborts a scan's requests and refuses its commit when the tenure ends mid-scan", async () => {
    const [repo] = repos as [FakeRepository];
    gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    sources.add("b1", repo, [reviewer.id], "enrolling");
    let broke = false;
    const a = poller("daemon-a", {
      reader: (_source, token, etags) => {
        const inner = new GitHubReadClient({ baseUrl: gh.url, token, etags, now: () => gh.now() });
        return Object.assign(Object.create(inner) as GitHubReadClient, {
          reviews: async (...args: Parameters<GitHubReadClient["reviews"]>) => {
            // The lease is broken while the scan is between requests.
            if (!broke) {
              broke = true;
              await leases.forceRelease(FEEDBACK_INTAKE_LEASE);
              await leases.acquire({ resource: FEEDBACK_INTAKE_LEASE, holder: "daemon-b", ttlMs: 180_000 });
            }
            return inner.reviews(...args);
          },
        });
      },
    });
    expect(await a.tick()).toEqual({ status: "standby" });
    expect(sources.bindings.get("b1")).toMatchObject({ state: "enrolling", revision: 1 });
    expect(await journal.baseline(repo.id, "b1")).toBeUndefined();
    expect(await states(repo)).toEqual([]);
  });

  it("never commits a journal record after the lease changed hands between its proof and its write", async () => {
    const [repo] = repos as [FakeRepository];
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    review(repo, pr.number, "before");
    sources.add("b1", repo, [reviewer.id], "enrolling");
    // The order in which a's journal records became durable and b took the lease.
    const order: string[] = [];
    let takeover: Promise<void> | undefined;
    // a's first observation: once its guard has passed (the proof), the lease is broken and b
    // tries to take it, and the write waits for that before it goes on to persist.
    const afterProof = async (guard: (() => void | Promise<void>) | undefined) => {
      await guard?.();
      if (takeover) return;
      takeover = (async () => {
        await leases.forceRelease(FEEDBACK_INTAKE_LEASE);
        await leases.acquire({ resource: FEEDBACK_INTAKE_LEASE, holder: "daemon-b", ttlMs: 180_000 });
        order.push("b-took-lease");
      })();
      await Promise.race([takeover, new Promise((resolve) => setTimeout(resolve, 25))]);
    };
    const racing: IntakeJournal = Object.assign(Object.create(journal) as IntakeJournal, {
      observe: async (...[observation, options]: Parameters<IntakeJournal["observe"]>) => {
        const written = await journal.observe(observation, {
          ...options,
          guard: () => afterProof(options?.guard),
        });
        order.push(`a-persisted-${written.event.nativeId}`);
        return written;
      },
    });
    const a = poller("daemon-a", { journal: racing });
    expect(await a.tick()).toEqual({ status: "standby" });
    await takeover;
    // Whatever a persisted, it persisted while its tenure was proven current: b's takeover waited
    // for the write it would otherwise have overtaken, and a wrote nothing after it.
    expect(order.at(-1)).toBe("b-took-lease");
    expect(order.filter((step) => step.startsWith("a-persisted"))).toHaveLength(1);
    expect(sources.bindings.get("b1")).toMatchObject({ state: "enrolling", revision: 1 });
    expect(await journal.baseline(repo.id, "b1")).toBeUndefined();
    // b fences a out and goes on from what is durable.
    const b = poller("daemon-b");
    expect(await b.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    expect((await journal.state(repo.id)).fence?.holder).toBe("daemon-b");
    expect(sources.bindings.get("b1")).toMatchObject({ state: "enabled", revision: 2 });
  });

  it("scans at most its budget of due sources per cycle, round-robin", async () => {
    repos.forEach((repo, i) => sources.add(`b${i + 1}`, repo, [reviewer.id]));
    for (const repo of repos)
      await journal.writeBaseline({
        repositoryId: repo.id,
        bindingId: `b${repos.indexOf(repo) + 1}`,
        maxPrNumber: 0,
        prNumbers: [],
        completedAt: new Date(gh.now()).toISOString(),
      });
    const p = poller("daemon-a", { timings: { sourcesPerCycle: 2 } });
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b1", "b2"] });
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b3"] });
    gh.advanceClock(MINUTE);
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b1", "b2"] });
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b3"] });
  });

  it("waits for the provider's retryAt after a rate limit, and backs off exponentially otherwise", async () => {
    const [one, two] = repos as [FakeRepository, FakeRepository];
    sources.add("b1", one, [reviewer.id], "enrolling");
    sources.add("b2", two, [reviewer.id], "enrolling");
    gh.fail({ path: new RegExp(`^/repositories/${one.id}$`), status: 429, retryAfter: 600 });
    gh.fail({ path: new RegExp(`^/repositories/${two.id}$`), status: 503, times: 2 });
    const p = poller();
    await p.tick();
    const start = gh.now();
    expect(healthOf(p, "b1")).toMatchObject({
      state: "backoff",
      errorKind: "rate-limited",
      failures: 1,
      nextScanAt: new Date(start + 600_000).toISOString(),
    });
    expect(healthOf(p, "b2")).toMatchObject({
      state: "backoff",
      errorKind: "unavailable",
      nextScanAt: new Date(start + MINUTE).toISOString(),
    });
    gh.advanceClock(MINUTE);
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b2"] });
    expect(healthOf(p, "b2")).toMatchObject({ failures: 2, nextScanAt: new Date(gh.now() + 2 * MINUTE).toISOString() });
    gh.advanceClock(2 * MINUTE);
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b2"] });
    expect(healthOf(p, "b2")).toMatchObject({ state: "ok", failures: 0 });
    expect(sources.bindings.get("b1")?.state).toBe("enrolling");
    gh.advanceClock(10 * MINUTE);
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b1", "b2"] });
    expect(sources.bindings.get("b1")?.state).toBe("enabled");
  });

  it("blocks a source whose token is refused without sending a request", async () => {
    const [repo] = repos as [FakeRepository];
    sources.add("b1", repo, [reviewer.id], "enrolling");
    const p = poller("daemon-a", {
      token: () => Promise.reject(new Error("no grant")),
    });
    expect(await p.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    expect(gh.requests).toEqual([]);
    expect(healthOf(p, "b1")).toMatchObject({ state: "blocked", reason: "source-secret-unavailable", failures: 1 });
    expect(sources.bindings.get("b1")?.state).toBe("enrolling");

    // Refused by the reader the transport calls: nothing is sent either.
    const q = poller("daemon-a", { token: async () => () => Promise.reject(new Error("wrong destination")) });
    gh.advanceClock(10 * MINUTE);
    await p.close();
    expect(await q.tick()).toEqual({ status: "ran", scanned: ["b1"] });
    expect(gh.requests).toEqual([]);
    expect(healthOf(q, "b1")).toMatchObject({ state: "blocked", reason: "source-secret-unavailable" });
  });

  it("shows a scan over its bound as saturated, and a baseline over it as incomplete", async () => {
    const [one, two] = repos as [FakeRepository, FakeRepository];
    for (const repo of [one, two])
      for (const ref of ["x", "y"]) gh.openPullRequest(repo.id, { head: { ref, sha: SHA_A } });
    sources.add("b1", one, [reviewer.id], "enrolling");
    await journal.writeBaseline({
      repositoryId: two.id,
      bindingId: "b2",
      maxPrNumber: 0,
      prNumbers: [],
      completedAt: new Date(gh.now()).toISOString(),
    });
    sources.add("b2", two, [reviewer.id]);
    const p = poller("daemon-a", { limits: { maxPullRequests: 1 } });
    await p.tick();
    expect(healthOf(p, "b1")).toMatchObject({
      state: "enrolling",
      reason: "baseline-incomplete",
      saturated: { pullRequests: true },
      failures: 0,
    });
    expect(healthOf(p, "b2")).toMatchObject({ state: "saturated", reason: "scan-saturated" });
    expect(sources.bindings.get("b1")?.state).toBe("enrolling");
  });

  it("suspends a binding whose repository was renamed, or whose journal lost its baseline", async () => {
    const [one, two] = repos as [FakeRepository, FakeRepository];
    sources.add("b1", one, [reviewer.id], "enrolling");
    sources.add("b2", two, [reviewer.id]); // enabled, but the journal has no baseline for it
    gh.renameRepository(one.id, "octo", "renamed");
    const p = poller();
    await p.tick();
    expect(sources.suspended).toEqual([
      ["b1", "repository-mismatch"],
      ["b2", "baseline-incomplete"],
    ]);
    expect(healthOf(p, "b1")).toMatchObject({ state: "blocked", reason: "repository-mismatch" });
    // Suspended bindings are not read again, their health is dropped, and with nothing left to poll
    // the lease is released.
    gh.clearRequests();
    expect(await p.tick()).toEqual({ status: "idle" });
    expect(gh.requests).toEqual([]);
    expect(p.health()).toEqual([]);
    expect(await leases.get(FEEDBACK_INTAKE_LEASE)).toBeUndefined();
  });

  it("moves a consumer's cursor only under its own tenure and journal fence (#2152)", async () => {
    const [repo] = repos as [FakeRepository];
    const pr = gh.openPullRequest(repo.id, { head: { ref: "feature", sha: SHA_A } });
    sources.add("b1", repo, [reviewer.id], "enrolling");
    const a = poller("daemon-a");
    const b = poller("daemon-b");
    const fenced = { code: "REVISION_STALE", details: { reason: "fenced" } };
    // Before any tenure: nothing moves.
    await expect(a.advanceCursor(repo.id, "batcher:x", 0)).rejects.toMatchObject(fenced);
    expect((await a.tick()).status).toBe("ran");
    review(repo, pr.number, "new");
    gh.advanceClock(MINUTE);
    expect((await a.tick()).status).toBe("ran");
    const [entry] = await journal.pending(repo.id, "batcher:x");
    // The holder moves it, with the fence its scans present.
    await a.advanceCursor(repo.id, "batcher:x", entry!.seq);
    const state = await journal.state(repo.id);
    expect(state.cursors["batcher:x"]).toBe(entry!.seq);
    expect(state.fence).toMatchObject({ holder: "daemon-a" });
    // A poller standing by moves nothing.
    expect(await b.tick()).toEqual({ status: "standby" });
    await expect(b.advanceCursor(repo.id, "batcher:y", entry!.seq)).rejects.toMatchObject(fenced);

    // b takes the lease and the fence; a, which still believes it holds its tenure, is refused.
    await leases.forceRelease(FEEDBACK_INTAKE_LEASE);
    gh.advanceClock(MINUTE);
    expect((await b.tick()).status).toBe("ran");
    await expect(a.advanceCursor(repo.id, "batcher:a", entry!.seq)).rejects.toMatchObject({ code: "REVISION_STALE" });
    await b.advanceCursor(repo.id, "batcher:b", entry!.seq);
    expect((await journal.state(repo.id)).cursors).toMatchObject({ "batcher:x": entry!.seq, "batcher:b": entry!.seq });
    expect((await journal.state(repo.id)).cursors["batcher:a"]).toBeUndefined();
  });

  it("takes one journal fence for a scan and a cursor write that ask together (#2152)", async () => {
    const [repo] = repos as [FakeRepository];
    sources.add("b1", repo, [reviewer.id], "enrolling");
    expect((await poller("daemon-a").tick()).status).toBe("ran");
    const before = (await journal.state(repo.id)).fence!.token;
    await leases.forceRelease(FEEDBACK_INTAKE_LEASE);
    // A new tenure whose scan waits on its token while the cursor write takes the fence.
    let release!: () => void;
    const gate = new Promise<void>((resolve) => (release = resolve));
    const c = poller("daemon-c", {
      token: async () => {
        await gate;
        return async () => "t-source";
      },
    });
    const ticking = c.tick();
    await expect.poll(async () => (await leases.get(FEEDBACK_INTAKE_LEASE))?.holder).toBe("daemon-c");
    await c.advanceCursor(repo.id, "batcher:x", 0).catch(() => undefined);
    release();
    // The scan presents the same fence: it is not refused as stale, and no second fence was taken.
    expect(await ticking).toEqual({ status: "ran", scanned: ["b1"] });
    expect((await journal.state(repo.id)).fence).toEqual({ holder: "daemon-c", token: before + 1 });
  });

  it("runs cycles on its own from start() until close(), and then releases the lease", async () => {
    const [repo] = repos as [FakeRepository];
    sources.add("b1", repo, [reviewer.id], "enrolling");
    const p = poller("daemon-a", { timings: { intervalMs: 5 } });
    p.start();
    await expect.poll(() => sources.bindings.get("b1")?.state).toBe("enabled");
    await p.close();
    expect(await leases.get(FEEDBACK_INTAKE_LEASE)).toBeUndefined();
    expect(await p.tick()).toEqual({ status: "closed" });
  });
});
