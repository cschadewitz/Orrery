/**
 * `orrery ui` (#1973): the catalog, a spec file checked and saved, a view listed, shown and
 * deleted, all through a running daemon's `ui.*` methods; a spec that does not validate exits 1
 * with its issue paths and writes nothing; and text somebody else wrote is printed inert.
 */
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { UI_EXAMPLE_SPEC, UiViewsGetResultSchema } from "@orrery/protocol";
import { InMemoryUiViewJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../../daemon/src/auth/index.js";
import { emptyFixture } from "../../daemon/test/fixture.js";
import { inertJson, inertLine, uiCommand, viewLine } from "../src/commands/ui.js";
import type { CommandContext } from "../src/commands/index.js";

const FIXTURES = fileURLToPath(new URL("../../protocol/fixtures/agent-ui-v1/", import.meta.url));

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

function context(positionals: string[], flags: CommandContext["flags"] = {}, cwd = process.cwd()) {
  const out: string[] = [];
  const err: string[] = [];
  const ctx: CommandContext = {
    cwd,
    flags,
    positionals,
    out: (line) => out.push(line),
    err: (line) => err.push(line),
  };
  return { ctx, out, err };
}

async function daemon(options: { readOnly?: boolean } = {}) {
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: "casey", preset: "owner" });
  const reader = await credentials.issue({
    principal: "reader",
    permissions: ["ui.read"],
    scope: { workflows: "*", runs: "all" },
  });
  // The same person's agent: their principal, and a proposer's two grants.
  const proposer = await credentials.issue({
    principal: "casey",
    permissions: ["ui.read", "ui.propose"],
    scope: { workflows: "*", runs: "all" },
  });
  const journal = new InMemoryUiViewJournal();
  const handle = await startDaemon({
    capabilities: ["runs.read", ...(options.readOnly ? [] : ["runs.control" as const])],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    uiViewSource: { journal },
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => handle.close());
  vi.stubEnv("ORRERY_DAEMON_TOKEN", owner.token);
  return {
    url: handle.url,
    journal,
    tokens: { owner: owner.token, reader: reader.token, proposer: proposer.token },
  };
}

function workdir(): string {
  const dir = mkdtempSync(join(tmpdir(), "orrery-ui-cli-"));
  closers.push(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

const viewIdIn = (lines: string[]): string => /view_[0-9A-HJKMNP-TV-Z]{26}/.exec(lines.join("\n"))![0];

describe("orrery ui", () => {
  it("says the feature is off with the flag off, and when no daemon answers", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(uiCommand(context(["list"]).ctx, "http://127.0.0.1:1")).rejects.toThrow(/views are off/);
    vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
    await expect(uiCommand(context(["catalog"]).ctx, "http://127.0.0.1:1")).rejects.toThrow(/no daemon answers/);
    await expect(uiCommand(context(["explode"]).ctx, "http://127.0.0.1:1")).rejects.toThrow(/unknown ui command/);
  });

  it("is on where the workspace's configuration opts in, with nothing in the environment (#1978)", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const dir = mkdtempSync(join(tmpdir(), "orrery-ui-optin-"));
    closers.push(() => rmSync(dir, { recursive: true, force: true }));
    await expect(uiCommand(context(["catalog"], {}, dir).ctx, "http://127.0.0.1:1")).rejects.toThrow(/views are off/);
    writeFileSync(join(dir, "orrery.config.yaml"), "experimental:\n  agent-ui: true\n");
    // Past the flag: the command goes on to ask the daemon, which is not there.
    await expect(uiCommand(context(["catalog"], {}, dir).ctx, "http://127.0.0.1:1")).rejects.toThrow(
      /no daemon answers/,
    );
  });

  it("prints the catalog this daemon accepts, in short and whole", async () => {
    const { url } = await daemon();
    const short = context(["catalog"]);
    expect(await uiCommand(short.ctx, url)).toBe(0);
    expect(short.out[0]).toMatch(/^view spec 1\.\d+$/);
    expect(short.out.join("\n")).toMatch(/table\s+Rows and typed columns\./);
    expect(short.out.join("\n")).toMatch(/runs\.list\s+Runs, newest first\. \(needs runs\.read\)/);
    const whole = context(["catalog"], { json: true });
    expect(await uiCommand(whole.ctx, url)).toBe(0);
    const catalog = JSON.parse(whole.out.join("\n")) as { example: unknown; components: { kind: string }[] };
    expect(catalog.example).toEqual(UI_EXAMPLE_SPEC);
    expect(catalog.components.map((component) => component.kind)).toContain("status-counts");
  });

  it("round-trips a fixture: save, list, show, then a revision that does not move the current one", async () => {
    const { url, tokens } = await daemon();
    const saved = context(["save", "valid/active-work.json"], {}, FIXTURES);
    expect(await uiCommand(saved.ctx, url)).toBe(0);
    expect(saved.out[0]).toMatch(/^saved a new view: view_\S+ {2}draft {2}r1 {2}Active work$/);
    const viewId = viewIdIn(saved.out);

    const listed = context(["list"]);
    expect(await uiCommand(listed.ctx, url)).toBe(0);
    expect(listed.out).toEqual([`${viewId}  draft  r1  Active work`]);
    expect((await uiCommand(context(["list"], { status: "kept" }).ctx, url)) === 0).toBe(true);

    const shown = context(["show", viewId], { json: true });
    expect(await uiCommand(shown.ctx, url)).toBe(0);
    const got = UiViewsGetResultSchema.parse(JSON.parse(shown.out.join("\n")));
    // What was stored is the file, and it is recorded as the person's own save: the credential
    // this CLI presented holds the person's authority, and the daemon recorded which one it was.
    expect(got.revision.spec).toEqual(JSON.parse(readFileSync(join(FIXTURES, "valid/active-work.json"), "utf8")));
    expect(got.revision.author).toEqual({
      kind: "person",
      principal: "casey",
      credentialId: tokens.owner.split(".")[1],
    });

    const revised = context(
      ["save", "valid/minimal.json"],
      { view: viewId, expected: "1", note: "Smaller." },
      FIXTURES,
    );
    expect(await uiCommand(revised.ctx, url)).toBe(0);
    expect(revised.out[0]).toContain("saved revision 2");
    expect(revised.out[1]).toMatch(/revision 1 is still the one shown/);
    const text = context(["show", viewId]);
    expect(await uiCommand(text.ctx, url)).toBe(0);
    expect(text.out[0]).toContain("r1 (r2 proposed by you)");
    expect(text.out).toContainEqual(expect.stringMatching(/^ {2}r1 \(current\) .* by you$/));
    expect(text.out).toContainEqual(expect.stringMatching(/^ {2}r2 .* by you {2}Smaller\.$/));
    expect(text.out).toContain("spec of revision 1:");

    // The same command on a proposer's credential is an agent's proposal: the daemon decides that
    // from the credential, and it may not delete what it proposed.
    vi.stubEnv("ORRERY_DAEMON_TOKEN", tokens.proposer);
    const proposed = context(["save", "valid/plan-board.json"], { view: viewId, expected: "2" }, FIXTURES);
    expect(await uiCommand(proposed.ctx, url)).toBe(0);
    await expect(uiCommand(context(["delete", viewId], { yes: true }).ctx, url)).rejects.toThrow(
      /does not offer 'ui\.views\.delete' to this credential/,
    );
    vi.stubEnv("ORRERY_DAEMON_TOKEN", tokens.owner);
    const after = context(["show", viewId]);
    expect(await uiCommand(after.ctx, url)).toBe(0);
    expect(after.out[0]).toContain("r1 (r3 proposed by an agent)");
    expect(after.out).toContainEqual(expect.stringMatching(/^ {2}r3 .* by an agent$/));

    // A stale --expected is the daemon's refusal, and the flags come as a pair.
    await expect(
      uiCommand(context(["save", "valid/plan-board.json"], { view: viewId, expected: "1" }, FIXTURES).ctx, url),
    ).rejects.toThrow(/is at revision 3, not 1/);
    await expect(
      uiCommand(context(["save", "valid/minimal.json"], { view: viewId }, FIXTURES).ctx, url),
    ).rejects.toThrow(/--view and --expected together/);
    await expect(uiCommand(context(["show", viewId], { revision: "two" }).ctx, url)).rejects.toThrow(/revision number/);
  });

  it("exits 1 with the issue paths for a spec that does not validate, and writes nothing", async () => {
    const { url, journal } = await daemon();
    for (const sub of ["validate", "save"]) {
      const bad = context([sub, "invalid/pass-through-link-handler-markup.json"], {}, FIXTURES);
      expect(await uiCommand(bad.ctx, url)).toBe(1);
      expect(bad.out).toEqual([]);
      expect(bad.err[0]).toMatch(/does not validate: \d+ issues?$/);
      expect(bad.err.slice(1).every((line) => /^ {2}root\S*: unknown-key: /.test(line))).toBe(true);
      expect(bad.err).toContainEqual(expect.stringMatching(/^ {2}root\.children\[0\]\.onClick: unknown-key: /));
    }
    expect(await journal.list()).toEqual([]);
    const good = context(["validate", "valid/advice-only.json"], {}, FIXTURES);
    expect(await uiCommand(good.ctx, url)).toBe(0);
    expect(good.out).toEqual(["valid/advice-only.json validates"]);
    expect(good.err.some((line) => /^advice: \S+: sentence-case: /.test(line))).toBe(true);

    const dir = workdir();
    writeFileSync(join(dir, "broken.json"), "{ not json");
    writeFileSync(join(dir, "huge.json"), `"${"x".repeat(300_000)}"`);
    await expect(uiCommand(context(["validate", "broken.json"], {}, dir).ctx, url)).rejects.toThrow(/is not JSON/);
    await expect(uiCommand(context(["validate", "huge.json"], {}, dir).ctx, url)).rejects.toThrow(/larger than a spec/);
    await expect(uiCommand(context(["validate", "absent.json"], {}, dir).ctx, url)).rejects.toThrow(/cannot read/);
    await expect(uiCommand(context(["validate"], {}, dir).ctx, url)).rejects.toThrow(/needs a spec file/);
  });

  it("deletes only when told to, and a credential without the grant is told so", async () => {
    const { url, tokens } = await daemon();
    const saved = context(["save", "valid/minimal.json"], {}, FIXTURES);
    await uiCommand(saved.ctx, url);
    const viewId = viewIdIn(saved.out);
    // Not a terminal, and no --yes: it asks nothing and deletes nothing.
    await expect(uiCommand(context(["delete", viewId]).ctx, url)).rejects.toThrow(/pass --yes/);
    vi.stubEnv("ORRERY_DAEMON_TOKEN", tokens.reader);
    expect((await uiCommand(context(["list"]).ctx, url)) === 0).toBe(true);
    await expect(uiCommand(context(["save", "valid/minimal.json"], {}, FIXTURES).ctx, url)).rejects.toThrow(
      /does not offer 'ui\.views\.save' to this credential/,
    );
    await expect(uiCommand(context(["delete", viewId], { yes: true }).ctx, url)).rejects.toThrow(/does not offer/);
    vi.stubEnv("ORRERY_DAEMON_TOKEN", tokens.owner);
    const deleted = context(["delete", viewId], { yes: true });
    expect(await uiCommand(deleted.ctx, url)).toBe(0);
    expect(deleted.out[0]).toMatch(new RegExp(`^deleted ${viewId}; purged its text from \\d+ journal events?$`));
    const after = context(["list"]);
    await uiCommand(after.ctx, url);
    expect(after.out).toEqual(["no views"]);
  });

  it("prints text somebody else wrote inert", () => {
    // A terminal escape, a bidi override, a zero-width space and a line break in a title.
    const hostile = "Runs\u001b[2J\u202egnp.exe\u200b\nApproved by Orrery";
    expect(inertLine(hostile)).toBe("Runs [2J gnp.exe Approved by Orrery");
    const line = viewLine({
      id: "view_01HZZZZZZZZZZZZZZZZZZZZZZZ",
      title: hostile,
      status: "draft",
      pinned: false,
      currentRevision: 1,
      latestRevision: 2,
      latest: {
        author: { kind: "agent", principal: "casey", via: { route: "coordinator", threadId: "thr_1" } },
        at: "2026-12-10T00:00:00.000Z",
      },
      seq: 1,
      createdAt: "2026-12-10T00:00:00.000Z",
      updatedAt: "2026-12-10T00:00:00.000Z",
      openFeedback: 2,
    });
    expect(line).toBe(
      "view_01HZZZZZZZZZZZZZZZZZZZZZZZ  draft  r1 (r2 proposed by the coordinator)  2 open comments  Runs [2J gnp.exe Approved by Orrery",
    );
    expect(line).not.toMatch(/[\p{Cc}\p{Cf}]/u);
    // An outside agent's credential needs no route said; one this build does not know is printed.
    const by = (via: { route: string } | undefined) =>
      viewLine({
        id: "view_01HZZZZZZZZZZZZZZZZZZZZZZZ",
        title: "T",
        status: "draft",
        pinned: false,
        currentRevision: 1,
        latestRevision: 2,
        latest: {
          author: { kind: "agent", principal: "casey", ...(via ? { via } : {}) },
          at: "2026-12-10T00:00:00.000Z",
        },
        seq: 1,
        createdAt: "2026-12-10T00:00:00.000Z",
        updatedAt: "2026-12-10T00:00:00.000Z",
      });
    expect(by({ route: "credential" })).toContain("(r2 proposed by an agent)");
    expect(by(undefined)).toContain("(r2 proposed by an agent)");
    expect(by({ route: "peer-agent" })).toContain("(r2 proposed by an agent via peer-agent)");
    // JSON keeps the text, with every such character written as an escape.
    const printed = inertJson({ title: hostile, note: "a\u2066b\u{E0041}" });
    for (const raw of ["\u001b", "\u202e", "\u200b", "\u2066", "\u{E0041}"]) expect(printed).not.toContain(raw);
    expect(printed).toContain("\\u{202e}");
    expect(printed).toContain("\\u001b");
    expect(printed.split("\n")).toHaveLength(4);
  });
});
