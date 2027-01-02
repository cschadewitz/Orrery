/**
 * A backup of the store holds everything durable in it (#2429): what every feature keeps there
 * survives a carry-forward's backup and a restore, an agent's own `.lock` files included, and a
 * new store location fails here until the recovery inventory names it.
 */
import { createHash } from "node:crypto";
import { cp, mkdir, readdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import {
  hookCommandVariables,
  HookDefinitionSchema,
  hookDigest,
  hookRef,
  hookSourceId,
  peerRunScopeId,
  sealUiSpec,
  sha256,
  trackerRecordId,
  TRACKERS_FLAG,
  type FeatureContext,
  type UsageEntry,
} from "@orrery/core";
import {
  carryStoreForward,
  convertedSourceChanged,
  convertStoreToSqlite,
  EffectOutbox,
  FileMediaStore,
  fileStores,
  FileTrackerSourceStore,
  HOOK_EFFECT_OUTBOX_DIR,
  HOOK_MCP_EFFECT_OUTBOX_DIR,
  HookHttpEffectRecordSchema,
  HookMcpEffectRecordSchema,
  JsonlCoordinatorJournal,
  JsonlDurableInbox,
  JsonlExperimentJournal,
  UsageLedger,
  JsonlMailboxJournal,
  JsonlUiViewJournal,
  openHookJournal,
  openHookTrustStore,
  posixPrivateCopy,
  STORE_FORMAT_BACKUP_DIR,
  STORE_FORMAT_BACKUP_SLOTS,
  STORE_FORMAT_FILE,
  sqliteStores,
  SUPPORTED_STORE_FORMATS,
  type Stores,
  workspaceIdentity,
} from "@orrery/store";
import { readArchive, writeArchiveSlot } from "../src/backup-archive.js";
import { snapshotStore } from "../src/store-format-carryover.js";
import { inventoryRecoveryRoots } from "../src/recovery-inventory.js";
import {
  STORE_COMPONENTS,
  STORE_NOT_DURABLE,
  type RecoveryComponent,
  type RecoveryManifest,
} from "../src/recovery-manifest.js";
import { validateRecoveryManifest } from "../src/recovery-validation.js";
import { JOURNAL, opening } from "./conformance/hook-journal-conformance.js";
import { created, EVALS_ON, EXPERIMENT, started, TRIALS } from "./fixtures/experiments.js";
import { populated } from "./fixtures/sqlite-store-fixture.js";

const ON: FeatureContext = { env: { ORRERY_EXPERIMENTAL: "coordinator" } };
const THREAD = "thr_01JF0000000000000000000000";
const VIEW = "view_01JF0000000000000000000000";
const SCOPE = peerRunScopeId("run_BACKUP");
const DELIVERY = `hd_${"0".repeat(26)}`;
const DIGEST = `sha256:${"a".repeat(64)}`;
const AT = "2026-12-24T00:00:00.000Z";
const MEDIA = "med_01JF0000000000000000000000";
const PICTURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0, 0xff, 0xfe]);
const posixOnly = it.skipIf(process.platform === "win32");

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

const httpEffects = (dir: string) =>
  new EffectOutbox(new JsonlDurableInbox(join(dir, HOOK_EFFECT_OUTBOX_DIR), HookHttpEffectRecordSchema));
const mcpEffects = (dir: string) =>
  new EffectOutbox(new JsonlDurableInbox(join(dir, HOOK_MCP_EFFECT_OUTBOX_DIR), HookMcpEffectRecordSchema));

/** A file store holding a record from each of these features, written by its own store. */
const USAGE_ON = { env: { ORRERY_INCUBATING: "usage-ledger" } };
const USAGE: UsageEntry = {
  id: "run_BACKUP#3",
  at: "2026-12-01T00:00:00.000Z",
  observedAt: "2026-12-01T00:00:00.000Z",
  throughSeq: 3,
  runId: "run_BACKUP",
  workflowId: "build",
  stepRunId: "s",
  sessionId: "a",
  agentId: "claude",
  hostId: "local",
  project: "/w",
  tokens: { state: "reported", input: 10, cachedInput: 0, output: 1 },
  cost: { state: "unknown", reason: "not-reported" },
};

async function storeWithEverything(): Promise<string> {
  const dir = await populated();
  dirs.push(dirname(dir));
  await workspaceIdentity(dir);
  await new JsonlCoordinatorJournal(dir, { features: ON }).append(THREAD, {
    type: "thread.opened",
    origin: { kind: "person", principal: "casey" },
    payload: { threadId: THREAD, owner: "casey", title: "Nightly" },
  });
  await new JsonlUiViewJournal(dir).append(VIEW, {
    type: "view.created",
    author: { kind: "agent", principal: "casey" },
    payload: {
      viewId: VIEW,
      owner: "casey",
      title: "Active work",
      ...sealUiSpec({ title: "Active work", root: { id: "root", kind: "stack" } }),
    },
  });
  await new JsonlMailboxJournal(dir).append(SCOPE, () => ({
    type: "scope.opened",
    at: AT,
    version: 1,
    scope: { kind: "run", scopeId: SCOPE, rootRunId: "run_BACKUP" },
  }));
  const experiments = new JsonlExperimentJournal(dir, { features: EVALS_ON });
  await experiments.append(EXPERIMENT, created);
  await experiments.append(EXPERIMENT, started(TRIALS[0], "run_BACKUP"));
  const source = { provider: "github", instance: "https://api.github.com", namespace: "repository:1" };
  await new FileTrackerSourceStore(dir, { features: { env: { ORRERY_INCUBATING: TRACKERS_FLAG } } }).create({
    version: 1,
    id: trackerRecordId(source),
    source,
    name: "acme/widgets",
    secret: "gh-issues",
    state: "off",
    createdAt: "2026-01-01T00:00:00.000Z",
    mappings: [],
  });
  await new UsageLedger(dir, { features: USAGE_ON }).record([USAGE]);
  await openHookJournal(dir).open(JOURNAL, opening(1));
  const attempt = {
    v: 1 as const,
    effectId: `${DELIVERY}.1`,
    deliveryId: DELIVERY,
    attempt: 1,
    hookRef: "daemon/notify",
    event: "run.finished" as const,
    createdAt: AT,
  };
  await httpEffects(dir).recordIntent(JOURNAL, { ...attempt, kind: "hook.http", bodyDigest: DIGEST, bodyBytes: 2 });
  await mcpEffects(dir).recordIntent(JOURNAL, {
    ...attempt,
    kind: "hook.mcp",
    server: "chat",
    tool: "post",
    inputDigest: DIGEST,
    inputBytes: 2,
  });
  // Media a run's log names (#2536), and a lock on it that a crash left.
  const contentHash = await new FileMediaStore(dir).put(PICTURE);
  const media = [{ id: MEDIA, mediaType: "image/png", size: PICTURE.length, contentHash }];
  await fileStores(dir).events.append({
    type: "agent.update",
    runId: "run_PICTURE",
    payload: { stepRunId: "s1", sessionId: "a1", update: { kind: "tool_call_update", media } },
  });
  await mkdir(join(dir, "media", `${contentHash}.lock`));
  await mkdir(join(dir, "work", "bump-yarn.lock"), { recursive: true });
  await writeFile(join(dir, "work", "bump-yarn.lock", "spec.md"), "the spec");
  await mkdir(join(dir, "program", "req_1"), { recursive: true });
  await writeFile(join(dir, "program", "req_1", "Cargo.lock"), "the pins");
  return dir;
}

async function expectEverything(dir: string, open: (dir: string) => Stores = fileStores): Promise<void> {
  expect(await new JsonlCoordinatorJournal(dir, { features: ON }).read(THREAD)).toHaveLength(1);
  expect((await new JsonlUiViewJournal(dir).state(VIEW)).view).toMatchObject({ id: VIEW, title: "Active work" });
  expect(await new JsonlMailboxJournal(dir).list()).toEqual([SCOPE]);
  expect(await new JsonlExperimentJournal(dir, { features: EVALS_ON }).state(EXPERIMENT)).toMatchObject({
    trials: [{ runId: "run_BACKUP" }, { attempt: 0 }],
  });
  expect(await openHookJournal(dir).read(JOURNAL)).toHaveLength(1);
  expect(await httpEffects(dir).get(JOURNAL, `${DELIVERY}.1`)).toMatchObject({ state: "pending" });
  expect(await mcpEffects(dir).get(JOURNAL, `${DELIVERY}.1`)).toMatchObject({ state: "pending" });
  // The restored log names the picture, and what it names is there.
  const restored = open(dir);
  const [event] = await restored.events.read("run_PICTURE");
  const [named] = (event?.type === "agent.update" && event.payload.update.media) || [];
  expect(named).toMatchObject({ id: MEDIA, contentHash: sha256(PICTURE) });
  expect(Buffer.from((await restored.media!.read(named!.contentHash))!)).toEqual(PICTURE);
  restored.close?.();
  expect(await readFile(join(dir, "work", "bump-yarn.lock", "spec.md"), "utf8")).toBe("the spec");
  expect(await readFile(join(dir, "program", "req_1", "Cargo.lock"), "utf8")).toBe("the pins");
}

/** Record the store as the previous format's, so that it has to be carried forward. */
async function age(dir: string): Promise<void> {
  const file = join(dir, STORE_FORMAT_FILE);
  const marker = JSON.parse(await readFile(file, "utf8")) as Record<string, unknown>;
  await writeFile(file, JSON.stringify({ ...marker, epoch: SUPPORTED_STORE_FORMATS[0] }));
}

describe("a store backup and its restore (#2429)", () => {
  posixOnly("keeps what every feature stored, and agents' own .lock files", async () => {
    const dir = await storeWithEverything();
    // A trusted hook, with its pinned program.
    const config = join(dirname(dir), "config");
    await mkdir(join(config, "hooks"), { recursive: true });
    await writeFile(join(config, "hooks", "notify.sh"), "#!/bin/sh\n", { mode: 0o755 });
    const definition = HookDefinitionSchema.parse({
      id: "notify",
      event: "run.finished",
      command: { program: "${ORRERY_HOOKS_DIR}/notify.sh", interpreter: "/bin/sh" },
    });
    const origin = { scope: "daemon" as const };
    const hook = { origin, sourceId: hookSourceId(origin), ref: hookRef(origin, definition.id), definition };
    const subject = { hook, variables: hookCommandVariables(config, "posix"), roots: [] };
    const trust = openHookTrustStore(dir);
    await trust.trust({ ...subject, reviewed: await trust.inspect(subject), by: "owner" });
    // One of Orrery's own locks, which a backup leaves out.
    await mkdir(join(dir, "runs", "run_a.jsonl.lock"));
    await age(dir);

    const outcome = await carryStoreForward(dir, { appVersion: "0.11.0" });
    if (outcome.status !== "carried") throw new Error(outcome.status);
    expect(await readdir(join(outcome.backup, "runs"))).toEqual(["run_PICTURE.jsonl", "run_a.jsonl"]);
    // The documented way back: the store moved aside, and the backup copied into its place.
    const aside = `${dir}-aside`;
    await rename(dir, aside);
    await cp(outcome.backup.replace(dir, aside), dir, { recursive: true, preserveTimestamps: true });
    await rm(aside, { recursive: true });
    await expectEverything(dir);
    const restored = await openHookTrustStore(dir).check(hook, subject.variables);
    expect(restored).toMatchObject({ trusted: true, programDigest: hookDigest(Buffer.from("#!/bin/sh\n")) });
  });

  posixOnly("carries all of it into a store converted to SQLite, and notices a changed agent .lock file", async () => {
    const dir = await storeWithEverything();
    const outcome = await convertStoreToSqlite(dir, { appVersion: "0.11.0", publish: async () => {} });
    if (outcome.status !== "converted") throw new Error(outcome.status);
    await expectEverything(outcome.convertedDir, sqliteStores);
    expect(await convertedSourceChanged(outcome.convertedDir)).toMatchObject({ changed: false });
    await writeFile(join(dir, "program", "req_1", "Cargo.lock"), "other pins");
    expect(await convertedSourceChanged(outcome.convertedDir)).toMatchObject({ changed: true });
  });
});

/** What an Orrery before #2429 saw of a store: no name ending in `.lock` at all. */
const oldSnapshot = async (dir: string) =>
  [...(await snapshotStore(dir))].filter(([path]) => !path.split("/").some((part) => part.endsWith(".lock")));
const oldSignature = async (dir: string) =>
  createHash("sha256")
    .update(JSON.stringify((await oldSnapshot(dir)).map(([path, e]) => [path, e.type, e.mode, e.state])))
    .digest("hex");

describe("records an earlier Orrery made (#2429)", () => {
  posixOnly("does not call a converted store's source changed, but publishes no conversion missing files", async () => {
    const dir = await storeWithEverything();
    const outcome = await convertStoreToSqlite(dir, { appVersion: "0.10.0", publish: async () => {} });
    if (outcome.status !== "converted") throw new Error(outcome.status);
    const file = join(outcome.convertedDir, STORE_FORMAT_FILE);
    const marker = JSON.parse(await readFile(file, "utf8")) as { convertedFrom: { signature: string } };
    marker.convertedFrom.signature = await oldSignature(dir);
    await writeFile(file, JSON.stringify(marker));
    expect(await convertedSourceChanged(outcome.convertedDir)).toMatchObject({ changed: false });
    // Interrupted before it was published: that copy never had the agents' .lock files.
    const publish = () => convertStoreToSqlite(dir, { appVersion: "0.11.0", publish: async () => {} });
    await expect(publish()).rejects.toMatchObject({ reason: "SOURCE_CHANGED" });
    // With none there it is complete, and is published.
    await rm(join(dir, "work"), { recursive: true });
    await rm(join(dir, "program"), { recursive: true });
    marker.convertedFrom.signature = await oldSignature(dir);
    await writeFile(file, JSON.stringify(marker));
    expect(await publish()).toMatchObject({ status: "finished" });
  });

  posixOnly("finishes a Windows carryover from the archive it wrote", async () => {
    const dir = await storeWithEverything();
    await age(dir);
    const windows = { platform: "win32" as const, privacy: posixPrivateCopy, windowsCarryover: true };
    const carry = (boot: number) => carryStoreForward(dir, { ...windows, appVersion: "0.11.0", bootId: () => boot });
    await expect(carry(1)).rejects.toMatchObject({ reason: "UNDURABLE" });
    const before = await readFile(join(dir, STORE_FORMAT_FILE));
    const done = await carry(2);
    if (done.status !== "carried") throw new Error(done.status);
    expect((await readArchive(done.backup)).entries.has("program/req_1/Cargo.lock")).toBe(true);
    // The same archive as an earlier Orrery wrote it, with the marker lost to a power cut.
    const manifestName = "format-backup.json";
    const { texts } = await readArchive(done.backup, { keep: [manifestName] });
    const { rule, ...manifest } = JSON.parse(texts.get(manifestName)!.toString("utf8")) as Record<string, unknown>;
    expect(rule).toBe(2);
    const entries = (await oldSnapshot(dir)).map(([path, { type }]) => ({ path, type }));
    await writeArchiveSlot(done.backup, dir, entries, [{ path: manifestName, text: JSON.stringify(manifest) }]);
    await writeFile(join(dir, STORE_FORMAT_FILE), before);
    expect(STORE_FORMAT_BACKUP_SLOTS.map((slot) => join(dir, STORE_FORMAT_BACKUP_DIR, slot))).toContain(done.backup);
    expect(await carry(3)).toMatchObject({ status: "carried", backup: done.backup });
  });
});

const CANDIDATE = "candidate";
const top = (path: string) => path.split("/")[0]!;

describe("the recovery inventory of a store (#2429)", () => {
  async function observe(dir: string): Promise<RecoveryManifest> {
    const identity = (await readFile(join(dir, "workspace-identity", "id"), "utf8")).trim();
    const present = new Set([...(await snapshotStore(dir)).keys(), ...(await readdir(dir))]);
    const components: RecoveryComponent[] = Object.entries(STORE_COMPONENTS).map(([id, paths]) => ({
      id,
      paths: [...paths],
      state: paths.every((path) => present.has(path)) ? "present" : "absent",
      candidateRef: CANDIDATE,
    }));
    const result = await inventoryRecoveryRoots({
      candidateRef: CANDIDATE,
      roots: [{ id: "store", role: "store", path: dir, expectedIdentity: identity, components }],
      references: [],
      external: [
        { id: "workspaces", kind: "workspace", state: "not-applicable" },
        { id: "credentials", kind: "credential", state: "not-applicable" },
      ],
    });
    if (!result.ok) throw new Error(result.reasons.join(","));
    return result.manifest;
  }
  const coverage = (manifest: RecoveryManifest) =>
    validateRecoveryManifest(JSON.stringify(manifest), { expectedCandidateRef: CANDIDATE }).coverage;
  const without = (manifest: RecoveryManifest, area: string): RecoveryManifest => ({
    ...manifest,
    roots: manifest.roots.map((root) => ({ ...root, entries: root.entries.filter((e) => top(e.path) !== area) })),
  });

  it("covers every feature's data, and fails when any of it is gone", async () => {
    const manifest = await observe(await storeWithEverything());
    expect(manifest.version).toBe(2);
    expect(coverage(manifest)).toEqual({ status: "passed", reasons: [] });
    for (const area of [
      "coordinator",
      "ui-views",
      "evals",
      "trackers",
      "usage",
      "peers",
      "hook-journal",
      "hook-effects",
      "hook-mcp-effects",
      "media",
      "work",
    ])
      expect(coverage(without(manifest, area)), area).toEqual({ status: "failed", reasons: ["COMPONENT_MISSING"] });
  });

  it("fails a version 2 manifest that does not declare one of them", async () => {
    const manifest = await observe(await storeWithEverything());
    const undeclared = without(manifest, "coordinator");
    undeclared.roots[0]!.components = undeclared.roots[0]!.components.filter((c) => c.id !== "coordinator");
    expect(coverage(undeclared)).toEqual({ status: "failed", reasons: ["COMPONENT_UNKNOWN"] });
  });

  it("judges a version 2 manifest from before a component by what it lists", async () => {
    const used = await observe(await storeWithEverything());
    for (const [id, area] of [
      ["evals", "evals"],
      ["trackers", "trackers"],
      ["media", "media"],
      ["usage-ledger", "usage"],
    ] as const) {
      const earlier = structuredClone(used);
      const [root] = earlier.roots;
      root!.components = root!.components.filter((c) => c.id !== id);
      expect(coverage(earlier), id).toEqual({ status: "failed", reasons: ["ENTRY_UNCLASSIFIED"] });
      expect(coverage(without(earlier, area)), id).toEqual({ status: "passed", reasons: [] });
    }
  });

  it("passes a store that never used them", async () => {
    const dir = await populated();
    dirs.push(dirname(dir));
    await workspaceIdentity(dir);
    expect(coverage(await observe(dir))).toEqual({ status: "passed", reasons: [] });
  });

  posixOnly("covers a store on SQLite, whose keys have another name", async () => {
    const dir = await storeWithEverything();
    const outcome = await convertStoreToSqlite(dir, { appVersion: "0.11.0", publish: async () => {} });
    if (outcome.status !== "converted") throw new Error(outcome.status);
    const manifest = await observe(outcome.convertedDir);
    expect(coverage(manifest)).toEqual({ status: "passed", reasons: [] });
    const { integrity } = validateRecoveryManifest(JSON.stringify(manifest), { expectedCandidateRef: CANDIDATE });
    expect(integrity.reasons).not.toContain("KEY_INVALID");
    expect(integrity.reasons).not.toContain("KEY_MISSING");
  });

  it("judges a version 1 manifest by what it lists: complete without the newer data, failed with it", async () => {
    const asV1 = (manifest: RecoveryManifest): RecoveryManifest => ({
      ...manifest,
      version: 1,
      roots: manifest.roots.map((root) => ({
        ...root,
        components: root.components.filter((c) => V1_COMPONENTS.has(c.id)),
      })),
    });
    const used = asV1(await observe(await storeWithEverything()));
    expect(coverage(used)).toEqual({ status: "failed", reasons: ["ENTRY_UNCLASSIFIED"] });
    const plain = structuredClone(used);
    plain.roots[0]!.entries = plain.roots[0]!.entries.filter((e) => V1_PATHS.has(top(e.path)));
    expect(coverage(plain)).toEqual({ status: "passed", reasons: [] });
  });
});

/** The components of a version 1 manifest, spelled out: what shipped does not change. */
const V1_COMPONENTS = new Set(
  (
    "runs artifacts artifact-index artifact-blobs private-execution private-execution-key private-workflows " +
    "private-workflows-key legacy-workflows requests work-items plans dependencies risks decisions plan-journals " +
    "claims leases request-admissions request-admission-locks admission-retries continuation-locators workspace-identity"
  ).split(" "),
);
const V1_PATHS = new Set(
  Object.entries(STORE_COMPONENTS)
    .filter(([id]) => V1_COMPONENTS.has(id))
    .flatMap(([, paths]) => paths.map(top)),
);

/**
 * Names the scan finds that are not entries of a store root: where each is. Add a name here only
 * when it is in another directory; one at the root of a store belongs in `STORE_COMPONENTS`, or in
 * `STORE_NOT_DURABLE` with why no backup needs it.
 */
const ELSEWHERE: Readonly<Record<string, string>> = {
  id: "workspace-identity/",
  pinned: "hooks/",
  "trust.json": "hooks/",
  "trust.journal": "hooks/",
  usage: "memory/",
  "journal.json": ".sqlite-switch/",
  aside: ".sqlite-switch/",
  ".execution-key.sqlite": "private-execution/ and private-workflows/",
  "feedback-effect-key": "the config directory's auth/",
  ".initialized": "the user-memory home",
  identity: "the user-memory home",
};

describe("a new store location (#2429)", () => {
  const packages = fileURLToPath(new URL("../../", import.meta.url));
  const files = readdirSync(packages, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .flatMap((entry) => {
      const src = join(packages, entry.name, "src");
      try {
        return readdirSync(src, { recursive: true, encoding: "utf8" })
          .filter((name) => /\.tsx?$/.test(name))
          .map((name) => ({ store: entry.name === "store", text: readFileSync(join(src, name), "utf8") }));
      } catch {
        return [];
      }
    });
  /** `const NAME = "x"` and `const NAME = join("x", …)`: the first path part each name stands for. */
  const constantsOf = (text: string) =>
    [...text.matchAll(/\bconst ([A-Z][A-Z_0-9]*) = (?:join\()?"([^"\n]+)"/g)].map((m) => [m[1]!, m[2]!] as const);
  const shared = new Map(files.flatMap(({ text }) => constantsOf(text)));
  const NAME = String.raw`("[^"\n]+"|[A-Z][A-Z_0-9]*)`;
  // join(storeDir, X), resolve(configDir, config.storeDir, X), join(resolve(configDir, config.storeDir), X) …
  const ROOT = String.raw`(?:resolve\([\w.]+, [\w.]*\bstoreDir\)|(?:[\w.]+, )?[\w.]*\bstoreDir)`;
  const inStoreDir = new RegExp(String.raw`\b(?:join|resolve|resolvePath)\(\s*${ROOT},\s*${NAME}\s*[,)]`, "g");
  // The stores themselves are given the root as `dir`.
  const inDir = new RegExp(String.raw`\bjoin\((?:this\.)?dir,\s*${NAME}\s*[,)]`, "g");
  const exported = /\bexport const [A-Z][A-Z_0-9]*_DIR = ("[^"\n]+")/g;
  const found = new Map<string, string>();
  for (const { store, text } of files) {
    const local = new Map(constantsOf(text));
    for (const pattern of store ? [inStoreDir, inDir, exported] : [inStoreDir])
      for (const [whole, argument] of text.matchAll(pattern)) {
        const name = argument!.startsWith('"')
          ? argument!.slice(1, -1)
          : (local.get(argument!) ?? shared.get(argument!));
        if (name && name !== "..") found.set(top(name), whole);
      }
  }

  it("is in the recovery inventory, or is left out of it with a reason", () => {
    // The scan still sees what it is for.
    for (const name of ["runs", "coordinator", "ui-views", "peers", "hooks", "hook-effects", "delegations", "feedback"])
      expect([...found.keys()]).toContain(name);
    const covered = new Set(Object.values(STORE_COMPONENTS).flatMap((paths) => paths.map(top)));
    const undecided = [...found].filter(
      ([name]) =>
        !covered.has(name) &&
        !Object.hasOwn(STORE_NOT_DURABLE, name) &&
        !Object.hasOwn(ELSEWHERE, name) &&
        !name.endsWith(".lock"),
    );
    expect(undecided).toEqual([]);
  });
});
