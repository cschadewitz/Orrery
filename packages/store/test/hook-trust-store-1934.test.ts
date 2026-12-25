/**
 * #1934: the hook trust store. No hook runs until its exact definition and program are trusted;
 * an edit to either ends trust; what runs is the pinned copy, never the original.
 */
import { execFile } from "node:child_process";
import {
  chmod,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  realpath,
  rename,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  hookCommandVariables,
  HookDefinitionSchema,
  hookDigest,
  hookRef,
  hookSourceId,
  isOrreryError,
  type DeclaredHook,
  type HookOrigin,
  type HookRefusedRoot,
} from "@orrery/core";
import {
  HOOK_TRUST_DIR,
  HOOK_TRUST_FILE,
  HOOK_TRUST_JOURNAL,
  HookTrustStore,
  openHookTrustStore,
  type HookTrustCheck,
  type HookTrustRecord,
} from "../src/index.js";

const run = promisify(execFile);
const posixOnly = it.skipIf(process.platform === "win32");

let base: string;
let storeDir: string;
let configDir: string;
let workspace: string;
let sentinel: string;
const variables = () => hookCommandVariables(configDir, "posix");
const roots = (): HookRefusedRoot[] => [{ source: "workspace.root", path: workspace }];

beforeEach(async () => {
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-trust-")));
  storeDir = join(base, "store");
  configDir = join(base, "config");
  workspace = join(base, "workspace");
  sentinel = join(base, "sentinel");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(workspace);
});
afterEach(async () => {
  await rm(base, { recursive: true, force: true });
});

function declared(definition: unknown, origin: HookOrigin = { scope: "daemon" }): DeclaredHook {
  const parsed = HookDefinitionSchema.parse(definition);
  return { origin, sourceId: hookSourceId(origin), ref: hookRef(origin, parsed.id), definition: parsed };
}

/** A shell script under ${ORRERY_HOOKS_DIR} that writes `word` to the sentinel file. */
async function script(name: string, word: string): Promise<string> {
  const path = join(configDir, "hooks", name);
  await writeFile(path, `#!/bin/sh\nprintf '%s' ${word} > "$SENTINEL"\nprintf '%s' ${word}\n`);
  await chmod(path, 0o755);
  return path;
}

function commandHook(program = "${ORRERY_HOOKS_DIR}/notify.sh", extra: Record<string, unknown> = {}): DeclaredHook {
  return declared({ id: "notify", event: "run.finished", command: { program, interpreter: "/bin/sh", ...extra } });
}

/**
 * What a runner does with a check: start a process only for a trusted hook, and only the pinned
 * copy (#1935 runs hooks; this is the gate it must pass).
 */
async function runIfTrusted(check: HookTrustCheck): Promise<string | undefined> {
  if (!check.trusted) return undefined;
  const [file, args] = check.interpreter ? [check.interpreter, [check.program!]] : [check.program!, []];
  const { stdout } = await run(file, args, { env: { ...process.env, SENTINEL: sentinel } });
  return stdout;
}

/** The owner's two steps: review `hook`, then trust exactly what the review showed. */
async function trustReviewed(store: HookTrustStore, hook: DeclaredHook): Promise<HookTrustRecord> {
  const subject = { hook, variables: variables(), roots: roots() };
  return store.trust({ ...subject, reviewed: await store.inspect(subject), by: "owner" });
}

async function sentinelText(): Promise<string | undefined> {
  return readFile(sentinel, "utf8").catch(() => undefined);
}

describe("hook trust store (#1934)", () => {
  posixOnly("an untrusted hook never starts a process; a trusted one runs its pinned copy", async () => {
    await script("notify.sh", "original");
    const store = openHookTrustStore(storeDir);
    const hook = commandHook();
    const before = await store.check(hook, variables());
    expect(before).toEqual({ trusted: false, ref: "daemon/notify", reason: "untrusted" });
    expect(await runIfTrusted(before)).toBeUndefined();
    expect(await sentinelText()).toBeUndefined();

    const record = await trustReviewed(store, hook);
    expect(record.programDigest).toBe(hookDigest(await readFile(join(configDir, "hooks", "notify.sh"))));
    expect(record.interpreterPath).toBe(await realpath("/bin/sh"));
    const after = await store.check(hook, variables());
    expect(after.trusted && after.program).toBe(
      join(storeDir, HOOK_TRUST_DIR, "pinned", record.programDigest!.slice("sha256:".length)),
    );
    expect(await runIfTrusted(after)).toBe("original");
    expect(await sentinelText()).toBe("original");
  });

  posixOnly("keeps the store and its pinned copies private: 0700 directories, 0700 copies, 0600 files", async () => {
    await script("notify.sh", "original");
    const store = openHookTrustStore(storeDir);
    const record = await trustReviewed(store, commandHook());
    const dir = join(storeDir, HOOK_TRUST_DIR);
    expect((await stat(dir)).mode & 0o777).toBe(0o700);
    expect((await stat(join(dir, "pinned"))).mode & 0o777).toBe(0o700);
    expect((await stat(join(dir, "pinned", record.programDigest!.slice(7)))).mode & 0o777).toBe(0o700);
    expect((await stat(join(dir, HOOK_TRUST_FILE))).mode & 0o777).toBe(0o600);
    expect((await stat(join(dir, HOOK_TRUST_JOURNAL))).mode & 0o777).toBe(0o600);
    // Committed and checkpointed: the journal is empty, the checkpoint holds the record.
    expect(await readFile(join(dir, HOOK_TRUST_JOURNAL), "utf8")).toBe("");
    const checkpoint = JSON.parse(await readFile(join(dir, HOOK_TRUST_FILE), "utf8"));
    expect(checkpoint).toEqual({ version: 1, seq: 1, records: [record] });
    expect((await readdir(dir)).filter((name) => name.endsWith(".tmp"))).toEqual([]);
  });

  posixOnly(
    "editing the original after trust makes the hook untrusted; the pinned copy is what would have run",
    async () => {
      const original = await script("notify.sh", "original");
      const store = openHookTrustStore(storeDir);
      const hook = commandHook();
      const record = await trustReviewed(store, hook);
      await writeFile(original, `#!/bin/sh\nprintf '%s' edited > "$SENTINEL"\n`);
      const check = await store.check(hook, variables());
      expect(check).toEqual({ trusted: false, ref: "daemon/notify", reason: "program-changed" });
      expect(await runIfTrusted(check)).toBeUndefined();
      expect(await sentinelText()).toBeUndefined();
      const pinned = join(storeDir, HOOK_TRUST_DIR, "pinned", record.programDigest!.slice(7));
      const { stdout } = await run("/bin/sh", [pinned], { env: { ...process.env, SENTINEL: sentinel } });
      expect(stdout).toBe("original");
      // Trusting again pins the new bytes; the old copy stays for whoever trusted it.
      const again = await trustReviewed(store, hook);
      expect(again.programDigest).not.toBe(record.programDigest);
      expect(await runIfTrusted(await store.check(hook, variables()))).toBe("");
      expect(await sentinelText()).toBe("edited");
    },
  );

  posixOnly("trusts only what was reviewed: a stale definition, program or interpreter is refused", async () => {
    const original = await script("notify.sh", "original");
    const store = openHookTrustStore(storeDir);
    const hook = commandHook();
    const subject = { hook, variables: variables(), roots: roots() };
    const reviewed = await store.inspect(subject);
    expect(reviewed).toEqual({
      ref: "daemon/notify",
      definitionDigest: expect.stringMatching(/^sha256:[0-9a-f]{64}$/),
      programPath: original,
      programDigest: hookDigest(await readFile(original)),
      interpreterPath: await realpath("/bin/sh"),
    });
    // Reviewing writes nothing.
    await expect(readdir(join(storeDir, HOOK_TRUST_DIR))).rejects.toMatchObject({ code: "ENOENT" });
    // The program changes after the review: the bytes that would be pinned are not the ones reviewed.
    await writeFile(original, `#!/bin/sh\nprintf '%s' changed > "$SENTINEL"\n`);
    const stale = [
      { ...subject, reviewed },
      { ...subject, hook: commandHook(undefined, { args: ["--more"] }), reviewed },
      { ...subject, reviewed: { ...reviewed, programDigest: hookDigest("#!/bin/sh\n"), interpreterPath: "/bin/bash" } },
      { ...subject, reviewed: { ...reviewed, ref: "daemon/other" } },
    ];
    for (const request of stale) {
      const refusal = await store.trust({ ...request, by: "owner" }).catch((error: unknown) => error);
      expect(isOrreryError(refusal, "REVISION_STALE")).toBe(true);
    }
    expect(await store.records()).toEqual([]);
    await expect(readdir(join(storeDir, HOOK_TRUST_DIR, "pinned"))).rejects.toMatchObject({ code: "ENOENT" });
    expect(await runIfTrusted(await store.check(hook, variables()))).toBeUndefined();
    expect(await sentinelText()).toBeUndefined();
    // Reviewing again and naming what is there now trusts exactly that.
    const record = await store.trust({ ...subject, reviewed: await store.inspect(subject), by: "owner" });
    expect(record.programDigest).toBe(hookDigest(await readFile(original)));
    expect((await store.check(hook, variables())).trusted).toBe(true);
  });

  posixOnly("swapping the original between check and execution cannot change what runs", async () => {
    const original = await script("notify.sh", "original");
    const store = openHookTrustStore(storeDir);
    const hook = commandHook();
    await trustReviewed(store, hook);
    const check = await store.check(hook, variables());
    expect(check.trusted).toBe(true);
    // Between the check and the start: the original is replaced, by rename and by link.
    const evil = join(base, "evil.sh");
    await writeFile(evil, `#!/bin/sh\nprintf '%s' swapped > "$SENTINEL"\nprintf '%s' swapped\n`);
    await chmod(evil, 0o755);
    await rename(original, `${original}.old`);
    await symlink(evil, original);
    expect(await runIfTrusted(check)).toBe("original");
    expect(await sentinelText()).toBe("original");
    // The next check sees the swap: the program now resolves elsewhere.
    expect(await store.check(hook, variables())).toEqual({
      trusted: false,
      ref: "daemon/notify",
      reason: "program-moved",
    });
  });

  posixOnly("the trust hash covers the definition: key order keeps trust, any change ends it", async () => {
    await script("notify.sh", "original");
    const store = openHookTrustStore(storeDir);
    await trustReviewed(store, commandHook());
    const reordered = declared({
      command: { interpreter: "/bin/sh", program: "${ORRERY_HOOKS_DIR}/notify.sh" },
      event: "run.finished",
      id: "notify",
    });
    expect((await store.check(reordered, variables())).trusted).toBe(true);
    for (const changed of [
      commandHook(undefined, { args: ["--loud"] }),
      declared({
        id: "notify",
        event: "run.finished",
        timeout: 5,
        command: { program: "${ORRERY_HOOKS_DIR}/notify.sh", interpreter: "/bin/sh" },
      }),
      declared({ id: "notify", event: "run.finished", http: { url: "https://hooks.example.com/x" } }),
    ])
      expect(await store.check(changed, variables())).toEqual({
        trusted: false,
        ref: "daemon/notify",
        reason: "definition-changed",
      });
    // The same definition declared in another scope is another hook.
    const elsewhere = declared(
      {
        id: "notify",
        event: "run.finished",
        command: { program: "${ORRERY_HOOKS_DIR}/notify.sh", interpreter: "/bin/sh" },
      },
      { scope: "workflow", workflowId: "deploy" },
    );
    expect((await store.check(elsewhere, variables())).trusted).toBe(false);
  });

  posixOnly("revocation reaches every holder at its next check", async () => {
    await script("notify.sh", "original");
    const hook = commandHook();
    const daemon = openHookTrustStore(storeDir);
    await trustReviewed(daemon, hook);
    // Two runs, each with its own view of the store, and a CLI revoking through a third.
    const runA = openHookTrustStore(storeDir);
    const runB = openHookTrustStore(storeDir);
    expect((await runA.check(hook, variables())).trusted).toBe(true);
    expect((await runB.check(hook, variables())).trusted).toBe(true);
    expect(await openHookTrustStore(storeDir).revoke("daemon/notify", "owner")).toBe(true);
    for (const view of [runA, runB, daemon])
      expect(await view.check(hook, variables())).toEqual({
        trusted: false,
        ref: "daemon/notify",
        reason: "untrusted",
      });
    expect(await daemon.revoke("daemon/notify", "owner")).toBe(false);
  });

  posixOnly("refuses a program or interpreter inside a root agents can write, links resolved", async () => {
    const store = openHookTrustStore(storeDir);
    const inside = join(workspace, "hook.sh");
    await writeFile(inside, "#!/bin/sh\n");
    await symlink(inside, join(configDir, "hooks", "linked.sh"));
    for (const program of [inside, "${ORRERY_HOOKS_DIR}/linked.sh"]) {
      const refusal = await trustReviewed(store, commandHook(program)).catch((error: unknown) => error);
      expect(isOrreryError(refusal, "CONFIG_INVALID")).toBe(true);
      expect((refusal as Error).message).toContain("inside workspace.root");
    }
    // A bare interpreter name is resolved on PATH when trusted, and checked like a program.
    await script("notify.sh", "original");
    const bin = join(workspace, "bin");
    await mkdir(bin);
    await writeFile(join(bin, "node"), "#!/bin/sh\n");
    await chmod(join(bin, "node"), 0o755);
    const interpreted = commandHook(undefined, { interpreter: "node" });
    const env = { PATH: `relative/bin::${bin}` };
    const refusal = await trustReviewed(new HookTrustStore(storeDir, { env }), interpreted).catch(
      (error: unknown) => error,
    );
    expect((refusal as Error).message).toContain("interpreter is inside workspace.root");
    expect(await openHookTrustStore(storeDir).records()).toEqual([]);
  });

  posixOnly("a damaged or loosened pinned copy is not run", async () => {
    await script("notify.sh", "original");
    const store = openHookTrustStore(storeDir);
    const hook = commandHook();
    const record = await trustReviewed(store, hook);
    const pinned = join(storeDir, HOOK_TRUST_DIR, "pinned", record.programDigest!.slice(7));
    await chmod(pinned, 0o755);
    expect(await store.check(hook, variables())).toMatchObject({ trusted: false, reason: "pinned-copy-damaged" });
    await chmod(pinned, 0o700);
    await writeFile(pinned, "#!/bin/sh\necho tampered\n");
    expect(await store.check(hook, variables())).toMatchObject({ trusted: false, reason: "pinned-copy-damaged" });
    await rm(pinned);
    expect(await store.check(hook, variables())).toMatchObject({ trusted: false, reason: "pinned-copy-damaged" });
  });

  posixOnly("trusts an http hook by its definition alone", async () => {
    const store = openHookTrustStore(storeDir);
    const hook = declared({ id: "post", event: "run.finished", http: { url: "https://hooks.example.com/x" } });
    const record = await trustReviewed(store, hook);
    expect(record).not.toHaveProperty("programDigest");
    expect(await store.check(hook, variables())).toEqual({
      trusted: true,
      ref: "daemon/post",
      trustHash: record.trustHash,
    });
  });
});

describe("an mcp hook's trust covers its server's definition (#1943)", () => {
  const page = () => declared({ id: "page", event: "run.finished", mcp: { server: "pager", tool: "page" } });

  posixOnly(
    "a server defined otherwise ends trust until it is reviewed again; the old review trusts nothing",
    async () => {
      let defined: string | undefined = "m1:a";
      const store = openHookTrustStore(storeDir, { serverDefinition: (s) => (s === "pager" ? defined : undefined) });
      const subject = { hook: page(), variables: variables(), roots: roots() };
      const reviewed = await store.inspect(subject);
      await store.trust({ ...subject, reviewed, by: "owner" });
      expect(await store.check(page(), variables())).toMatchObject({ trusted: true, serverDefinition: "m1:a" });

      defined = "m1:b";
      expect(await store.check(page(), variables())).toMatchObject({ trusted: false, reason: "definition-changed" });
      await expect(store.trust({ ...subject, reviewed, by: "owner" })).rejects.toMatchObject({
        code: "REVISION_STALE",
      });
      await trustReviewed(store, page());
      expect(await store.check(page(), variables())).toMatchObject({ trusted: true, serverDefinition: "m1:b" });

      defined = undefined;
      expect(await store.check(page(), variables())).toMatchObject({ trusted: false, reason: "definition-changed" });
      await expect(store.inspect(subject)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    },
  );

  posixOnly("a store that is not told how servers are defined trusts no mcp hook", async () => {
    await expect(trustReviewed(openHookTrustStore(storeDir), page())).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});

describe("hook trust store durability (#1934)", () => {
  posixOnly("readers never write: checking an empty store creates nothing", async () => {
    const store = openHookTrustStore(storeDir);
    expect(await store.check(commandHook(), variables())).toMatchObject({ reason: "untrusted" });
    expect(await store.records()).toEqual([]);
    await expect(stat(storeDir)).rejects.toMatchObject({ code: "ENOENT" });
  });

  posixOnly("a committed journal line is seen before its checkpoint; a torn last line never is", async () => {
    await script("notify.sh", "original");
    const store = openHookTrustStore(storeDir);
    const hook = commandHook();
    const record = await trustReviewed(store, hook);
    const dir = join(storeDir, HOOK_TRUST_DIR);
    // A crash after the journal line for a revoke was flushed, before the checkpoint.
    await writeFile(
      join(dir, HOOK_TRUST_JOURNAL),
      `${JSON.stringify({ seq: 2, op: "revoke", ref: "daemon/notify", at: "2026-01-01T00:00:00.000Z", by: "owner" })}\n`,
    );
    expect(await store.records()).toEqual([]);
    // A crash in the middle of writing a line: not committed, so not seen.
    await writeFile(join(dir, HOOK_TRUST_JOURNAL), `{"seq":2,"op":"revoke","ref":"daemon/no`);
    expect(await store.records()).toEqual([record]);
    // The next writer folds the committed state and drops the torn tail before appending.
    expect(await store.revoke("daemon/notify", "owner")).toBe(true);
    expect(JSON.parse(await readFile(join(dir, HOOK_TRUST_FILE), "utf8"))).toEqual({ version: 1, seq: 2, records: [] });
    expect(await readFile(join(dir, HOOK_TRUST_JOURNAL), "utf8")).toBe("");
  });

  posixOnly("a gap or a malformed line is a damaged store, and nothing in it is trusted", async () => {
    await script("notify.sh", "original");
    const store = openHookTrustStore(storeDir);
    const hook = commandHook();
    await trustReviewed(store, hook);
    const journal = join(storeDir, HOOK_TRUST_DIR, HOOK_TRUST_JOURNAL);
    await writeFile(
      journal,
      `${JSON.stringify({ seq: 3, op: "revoke", ref: "daemon/x", at: "2026-01-01T00:00:00.000Z", by: "o" })}\n`,
    );
    await expect(store.check(hook, variables())).rejects.toMatchObject({ code: "STORE_FORMAT" });
    await writeFile(journal, `{"seq":2,"op":"trust"}\n`);
    await expect(store.records()).rejects.toMatchObject({ code: "STORE_FORMAT" });
  });

  it("is refused on Windows without the boundary that keeps it private", () => {
    expect(() => new HookTrustStore(storeDir, { platform: "win32" })).toThrow(
      expect.objectContaining({ code: "NOT_SUPPORTED" }),
    );
  });
});
