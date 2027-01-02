/** `orrery trackers` (#349) against the fake GitHub: add, preview, turn on, sync, and what each refuses. */
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FileTrackerSourceStore } from "@orrery/store";
import { startFakeGitHub, type FakeGitHub } from "@orrery/testing/fake-github";
import { bootstrap } from "../src/bootstrap.js";
import { trackersCommand } from "../src/commands/trackers.js";

let dir: string;
let gh: FakeGitHub;
let repo: number;

const config = (purpose: string) => `version: 1
hosts: [{ id: local, type: local }]
secrets:
  gh-issues: { host: local, provider: env, name: GH_ISSUES, destination: ${JSON.stringify(gh.url)}, purpose: ${purpose} }
`;

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "planning-trackers");
  vi.stubEnv("GH_ISSUES", "issues-token-value");
  dir = await mkdtemp(join(tmpdir(), "orrery-trackers-cli-"));
  gh = await startFakeGitHub();
  gh.addToken("issues-token-value", gh.addUser("octo").id, { write: false });
  repo = gh.addRepository("octo", "widgets").id;
  await writeFile(join(dir, "orrery.config.yaml"), config("tracker-source"));
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await gh.close();
  await rm(dir, { recursive: true, force: true });
});

async function run(positionals: string[], flags: Record<string, string[] | boolean> = {}) {
  const out: string[] = [];
  const code = await trackersCommand(
    { cwd: dir, flags, positionals, out: (line) => out.push(line), err: () => {} },
    { baseUrl: gh.url, perPage: 2, now: () => gh.now() },
  );
  expect(code).toBe(0);
  return out.join("\n");
}
const json = async (positionals: string[], flags = {}) => JSON.parse(await run(positionals, { ...flags, json: true }));
const add = async (): Promise<string> =>
  (await json(["add", "github", "octo/widgets"], { secret: ["gh-issues"] })).id as string;

describe("orrery trackers", () => {
  it("previews without keeping anything, and imports only once turned on", async () => {
    const one = gh.openIssue(repo, { title: "First", labels: ["priority:high"] });
    const two = gh.openIssue(repo, { title: "Second", milestone: "v1" });
    gh.openIssue(repo, { title: "Third" });
    gh.setBlockedBy(repo, two.number, [one.id]);
    const id = await add();

    await expect(run(["on", id])).rejects.toMatchObject({ message: expect.stringMatching(/preview/) });
    await expect(run(["sync", id])).rejects.toMatchObject({ message: expect.stringMatching(/is off/) });

    const preview = await run(["preview", id]);
    expect(preview).toContain("3 add");
    expect(preview).toContain(`waits for ${one.number}-first`);
    expect(preview).toContain("nothing was kept");
    expect((await json(["list"])).trackers).toMatchObject([{ id, state: "off", issues: 0 }]);

    await run(["on", id]);
    expect((await json(["sync", id])).changes).toHaveLength(3);
    expect(await run(["sync", id])).toContain("nothing changed");

    gh.advanceClock(5_000);
    gh.editIssue(repo, one.number, { state: "closed", stateReason: "completed" });
    expect((await json(["sync", id])).changes).toMatchObject([
      { action: "update", fields: ["state"], proposal: { status: "done", slug: `${one.number}-first` } },
    ]);
    gh.deleteIssue(repo, two.number);
    expect(await run(["sync", id])).toContain("nothing changed");
    expect(await run(["sync", id], { full: true })).toContain("1 deleted");
    expect((await json(["list"])).trackers).toMatchObject([{ issues: 3 }]);
  });

  it("puts only the issues it is given in a plan, once, and as they were last synced", async () => {
    const [epic, one, two, three, done] = ["Epic", "One", "Two", "Three", "Done"].map((title) =>
      gh.openIssue(repo, { title, body: `${title} text` }),
    );
    gh.setBlockedBy(repo, two!.number, [one!.id, three!.id, done!.id]);
    gh.editIssue(repo, done!.number, { state: "closed", stateReason: "completed" });
    const id = await add();
    await run(["preview", id]);
    await expect(run(["pick", id, "2"])).rejects.toMatchObject({ message: expect.stringMatching(/is off/) });
    await run(["on", id]);
    await run(["sync", id]);
    await expect(run(["pick", id])).rejects.toMatchObject({ message: expect.stringMatching(/issues to add/) });
    await expect(run(["pick", id, "99"])).rejects.toMatchObject({ message: expect.stringMatching(/no issue '99'/) });
    await expect(run(["pick", id, "2"], { plan: "typo" } as never)).rejects.toMatchObject({ code: "PLAN_NOT_FOUND" });
    // One that cannot be added: none is.
    await expect(run(["pick", id, "3", String(done!.number)])).rejects.toMatchObject({
      message: expect.stringMatching(/closed/),
    });

    const slug = (issue: typeof one) => `${issue!.number}-${issue!.title.toLowerCase()}`;
    const first = await json(["pick", id, `#${two!.number}`, String(one!.number)]);
    expect(first).toMatchObject({
      plan: "default",
      items: [
        { slug: slug(two), status: "pending", added: true, waitsOutside: [slug(three)] },
        { slug: slug(one), added: true, waitsOutside: [] },
      ],
    });
    gh.advanceClock(5_000);
    gh.editIssue(repo, two!.number, { title: "Changed", body: "do something else" });
    await run(["sync", id]);
    const again = await json(["pick", id, String(two!.number), String(three!.number)]);
    expect(again.items).toMatchObject([
      { workItemId: first.items[0].workItemId, added: false, waitsOutside: [] },
      { slug: slug(three), added: true },
    ]);

    const { plan } = await bootstrap({ cwd: dir, logLevel: "error" });
    const { items } = await plan.snapshot((await plan.requirePlan("default")).id);
    expect(items.map((item) => item.slug).sort()).toEqual([slug(one), slug(two), slug(three)].sort());
    expect(items.some((item) => item.slug === slug(epic) || item.runId)).toBe(false);
    expect(items.find((item) => item.slug === slug(two))).toMatchObject({ title: "Two", description: "Two text" });
    expect(await run(["pick", id, String(one!.number)])).toMatch(/already there[\s\S]*orrery plan dispatch default/);
    expect(new Set(gh.requests.map((request) => request.method))).toEqual(new Set(["GET"]));
  });

  it("goes on after a failure where it was, and says what failed", async () => {
    for (const title of ["a", "b", "c", "d", "e"]) gh.openIssue(repo, { title });
    const id = await add();
    await run(["preview", id]);
    await run(["on", id]);
    gh.setRateRemaining("issues-token-value", 1);
    await expect(run(["sync", id])).rejects.toMatchObject({ message: expect.stringMatching(/rate limit/) });
    const store = new FileTrackerSourceStore(join(dir, ".orrery"));
    expect((await store.get(id))!.mappings.length).toBeGreaterThan(0);
    expect(await run(["list"])).toContain("a full read is unfinished");
    gh.setRateRemaining("issues-token-value", 1_000);
    await run(["sync", id]);
    expect((await store.get(id))!.mappings).toHaveLength(5);
  });

  /** Run `watch`, doing one of `between` after each turn, and stop it after the last. */
  async function watch(between: (() => unknown)[], flags = {}) {
    const stop = new AbortController();
    const out: string[] = [];
    const err: string[] = [];
    const pauses: number[] = [];
    const code = await trackersCommand(
      { cwd: dir, flags, positionals: ["watch"], out: (line) => out.push(line), err: (line) => err.push(line) },
      {
        baseUrl: gh.url,
        perPage: 1,
        now: () => gh.now(),
        signal: stop.signal,
        pause: async (ms) => {
          await between[pauses.length]?.();
          if (pauses.push(ms) > between.length) stop.abort();
        },
      },
    );
    expect(code).toBe(0);
    return { out, err, pauses };
  }

  it("keeps what is on in sync until stopped, and follows one turned on or off meanwhile", async () => {
    const one = gh.openIssue(repo, { title: "One" });
    const id = await add();
    await run(["preview", id]);
    const edit = (title: string) => {
      gh.advanceClock(5_000);
      gh.editIssue(repo, one.number, { title });
    };
    let asked = 0;
    const { out, err, pauses } = await watch(
      [
        () => (expect(gh.requests.length).toBe((asked ||= gh.requests.length)), run(["on", id])),
        () => edit("Two"),
        () => {},
        () => (edit("Three"), run(["off", id])),
      ],
      { json: true },
    );
    expect(err).toEqual([]);
    expect(new Set(pauses)).toEqual(new Set([15 * 60_000]));
    // One line for each sync: none while it is off.
    expect(out.map((line) => JSON.parse(line).changes.map((c: { action: string }) => c.action))).toEqual([
      ["add"],
      ["update"],
      [],
    ]);
    const store = new FileTrackerSourceStore(join(dir, ".orrery"));
    expect((await store.get(id))!.mappings[0]!.item.title).toBe("Two");
  });

  it.each([false, true])(
    "after a rate limit leaves every repository of that token alone until it ends (changed meanwhile: %s)",
    async (changed) => {
      vi.stubEnv("GH_ALIAS", "issues-token-value");
      vi.stubEnv("GH_OTHER", "other-token-value");
      gh.addToken("other-token-value", gh.addUser("hubot").id, { write: false });
      const secret = (name: string) =>
        `{ host: local, provider: env, name: ${name}, destination: ${JSON.stringify(gh.url)}, purpose: tracker-source }`;
      await writeFile(
        join(dir, "orrery.config.yaml"),
        `${config("tracker-source")}  gh-alias: ${secret("GH_ALIAS")}\n  gh-other: ${secret("GH_OTHER")}\n`,
      );
      const repositories = { widgets: repo, gadgets: 0, tools: 0 };
      for (const name of ["gadgets", "tools"] as const) repositories[name] = gh.addRepository("octo", name).id;
      for (const [name, using] of [
        ["widgets", "gh-issues"],
        ["gadgets", "gh-alias"],
        ["tools", "gh-other"],
      ] as const) {
        for (const title of ["One", "Two"]) gh.openIssue(repositories[name], { title });
        const { id } = await json(["add", "github", `octo/${name}`], { secret: [using] });
        await run(["preview", id]);
        await run(["on", id]);
      }
      if (changed) {
        // Another process saves the record just before the limited sync keeps its first page.
        // eslint-disable-next-line @typescript-eslint/unbound-method -- called with its own store below
        const save = FileTrackerSourceStore.prototype.save;
        let once = true;
        vi.spyOn(FileTrackerSourceStore.prototype, "save").mockImplementation(async function (
          this: FileTrackerSourceStore,
          record,
        ) {
          if (once && record.scan) {
            once = false;
            await save.call(this, (await this.get(record.id))!);
          }
          return save.call(this, record);
        });
      }
      gh.setRateRemaining("issues-token-value", 1);
      const limited = () => gh.requests.filter(({ path }) => !path.includes(`/${repositories.tools}/`)).length;
      const before = limited();
      let asked = 0;
      try {
        const { out, err } = await watch(
          [
            () => void (asked = limited()),
            () => {
              // The second turn asked nothing with that token.
              expect(limited()).toBe(asked);
              gh.advanceClock(2 * 60 * 60_000);
              gh.setRateRemaining("issues-token-value", 1_000);
            },
          ],
          { json: true },
        );
        // One page, and the one request that was refused.
        expect(asked - before).toBe(2);
        expect(err).toEqual([
          expect.stringMatching(changed ? /changed meanwhile/ : /rate limit was reached; it ends at/),
        ]);
        const synced = out.map((line) => JSON.parse(line).name as string);
        expect(synced.slice(0, 2)).toEqual(["octo/tools", "octo/tools"]);
        expect(synced.slice(2).sort()).toEqual(["octo/gadgets", "octo/tools", "octo/widgets"]);
        expect([...out, ...err].join("\n")).not.toContain("token-value");
      } finally {
        vi.restoreAllMocks();
      }
    },
  );

  it("stops a sync that is under way, and keeps what it read", async () => {
    for (const title of ["a", "b", "c"]) gh.openIssue(repo, { title });
    const id = await add();
    await run(["preview", id]);
    await run(["on", id]);
    const stop = new AbortController();
    const before = gh.requests.length;
    const err: string[] = [];
    const watching = trackersCommand(
      { cwd: dir, flags: {}, positionals: ["watch"], out: () => {}, err: (line) => err.push(line) },
      {
        baseUrl: gh.url,
        perPage: 1,
        signal: stop.signal,
        now: () => (gh.requests.length > before && stop.abort(), gh.now()),
      },
    );
    expect(await watching).toBe(0);
    expect(err).toEqual([]);
    expect(await run(["list"])).toContain("a full read is unfinished");
    await run(["sync", id]);
    expect((await json(["list"])).trackers).toMatchObject([{ issues: 3, scanning: false }]);
  });

  it("never stores or prints the token, and never writes to GitHub", async () => {
    gh.openIssue(repo, { title: "First" });
    const id = await add();
    const said = [await run(["preview", id]), await run(["on", id]), await run(["sync", id]), await run(["list"])];
    expect(said.join("\n")).not.toContain("issues-token-value");
    for (const entry of await readdir(dir, { recursive: true, withFileTypes: true }))
      if (entry.isFile())
        expect(await readFile(join(entry.parentPath, entry.name), "utf8")).not.toContain("issues-token-value");
    expect(new Set(gh.requests.map((request) => request.method))).toEqual(new Set(["GET"]));
  });

  it("reads only a secret pinned for this use", async () => {
    await writeFile(join(dir, "orrery.config.yaml"), config("feedback-source"));
    await expect(add()).rejects.toMatchObject({ message: expect.stringMatching(/wrong-purpose/) });
    await writeFile(join(dir, "orrery.config.yaml"), config("tracker-source"));
    vi.stubEnv("GH_ISSUES", undefined);
    await expect(add()).rejects.toMatchObject({ message: expect.stringMatching(/not set in this process/) });
    expect(gh.requests).toEqual([]);
  });

  it("adds a repository once, and removes it only while it is off", async () => {
    const id = await add();
    await expect(add()).rejects.toMatchObject({ message: expect.stringMatching(/already added/) });
    await run(["preview", id]);
    await run(["on", id]);
    await expect(run(["remove", id])).rejects.toMatchObject({ message: expect.stringMatching(/turn it off/) });
    await run(["off", id]);
    await run(["remove", id]);
    expect(await run(["list"])).toBe("no tracker is added");
  });

  it("takes its options on the command line", async () => {
    const id = await add();
    await run(["preview", id]);
    vi.resetModules();
    const { main } = await import("../src/main.js");
    const out: string[] = [];
    const write = (chunk: unknown) => out.push(String(chunk)) > 0;
    vi.spyOn(process.stdout, "write").mockImplementation(write);
    vi.spyOn(process.stderr, "write").mockImplementation(write);
    try {
      expect(await main(["trackers", "list", "--json", "--cwd", dir])).toBe(0);
      // Off, so refused before GitHub is asked: the options themselves were understood.
      expect(await main(["trackers", "sync", id, "--full", "--all", "--cwd", dir])).toBe(1);
      expect(await main(["trackers", "add", "github", "x", "--secret", "gh-issues", "--cwd", dir])).toBe(1);
    } finally {
      vi.restoreAllMocks();
    }
    expect(out.join("")).toMatch(/"issues": 0[\s\S]*is off[\s\S]*takes github/);
  });

  it("refuses everything while the flag is off", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(run(["list"])).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });
});
