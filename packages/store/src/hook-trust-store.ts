/**
 * Hooks (#1934, experimental flag `hooks`; docs/hooks.md): the trust store. No hook runs until the
 * owner has trusted its exact definition and program; an edit by anyone else ends trust.
 *
 * **Trusting is an explicit, reviewed act.** `inspect` shows what trusting a hook would record
 * (its definition digest, its program's real path and digest, its interpreter's path) and writes
 * nothing. `trust` takes those values back as `reviewed` and refuses (`REVISION_STALE`) unless
 * the definition, the program bytes it reads and pins, and the interpreter are exactly the ones
 * named: what was reviewed is what is trusted, or nothing is. Nothing else trusts a hook; saving
 * or applying a configuration never does.
 *
 * **Layout**, under `<store>/hooks` (a directory only this user can open):
 *
 * - `trust.json`: the checkpoint, `{ version: 1, seq, records }`, one record per trusted hook
 *   reference: its trust hash (`hookTrustHash`), its program's digest and real path, the
 *   interpreter's absolute path, when and by whom.
 * - `trust.journal`: the write-ahead record, one JSON line per change (`trust` or `revoke`) with
 *   the next sequence number. Appending and flushing that line is the commit point.
 * - `pinned/<sha256 hex>` (and the program's extension on Windows): the program copies that run (hook-pinned-program.ts).
 *
 * **Writers** take `<store>/hooks/.trust.lock`, read the state, pin the program (the copy is
 * flushed before the record that names it), append the change to the journal and flush it (and
 * the directory when the journal is new), then write the next checkpoint to a new file, flush,
 * rename it over `trust.json` and flush the directory, and only then empty the journal the same
 * way. A crash at any point leaves either the old state or the new one, never part of a change.
 * A journal whose last line was torn by a crash is folded into a checkpoint before anything is
 * appended after it.
 *
 * **Readers** never write and never take the lock: they read the journal first and then the
 * checkpoint, and apply the journal's complete lines with a later sequence number. A writer
 * empties the journal only after the checkpoint holding its changes is durable, so this order
 * sees every committed change. A gap in the sequence or a malformed complete line is a damaged
 * store (`STORE_FORMAT`): nothing in it is trusted.
 *
 * **Checking** (`check`) is the gate every execution passes: it reads the store afresh each time,
 * so a revocation reaches every run at its next hook call, recomputes the trust hash from the
 * definition the run holds, re-reads and digests the original program where the definition
 * points now, and checks the pinned copy. Only then does it hand out the pinned copy's path,
 * which is the only file that runs: changing the original after the check changes nothing.
 *
 * **An `mcp` hook's server** (#1943) is what runs for it, so its definition in the catalog is part of
 * both digests: a hook whose server is changed is `definition-changed` until it is trusted again.
 *
 * **The outbound boundary** (`currentSync`, #1942): a synchronous read of one reference's record,
 * by the same reader rule, that an `http` send compares with the record its `check` saw as the
 * last thing before the request is made, with no await in between. A revocation, or a re-trust
 * to anything, between the check and the send ends that send.
 *
 * Windows needs the privacy backend (the packaged first-run boundary) for the directories and
 * the pinned copies; without it the store is refused, never used unverified.
 */
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { mkdir, open, readFile } from "node:fs/promises";
import { join } from "node:path";
import { z } from "zod";
import {
  canonicalHookJson,
  expandHookWord,
  HOOK_DIGEST,
  hookDigest,
  HookPathError,
  hookPathContains,
  hookPathRules,
  hookRealPath,
  hookSourceId,
  hookTrustHash,
  OrreryError,
  type DeclaredHook,
  type HookCommandVariables,
  type HookPathRules,
  type HookRefusedRoot,
  type RealPathOf,
} from "@orrery/core";
import { replaceFile, syncDirectory } from "./durable-file.js";
import { withFileLock } from "./file-lock.js";
import { resolveHookInterpreter } from "./hook-interpreter.js";
import {
  pinHookProgram,
  pinnedProgramIntact,
  pinnedProgramExtension,
  pinnedProgramPath,
  privateHookDirectory,
  readHookProgram,
  type HookPrivacy,
} from "./hook-pinned-program.js";
import type { PrivateCopyBackend } from "./store-format-carryover.js";

/** The trust store's directory under the store. */
export const HOOK_TRUST_DIR = "hooks";
export const HOOK_TRUST_FILE = "trust.json";
export const HOOK_TRUST_JOURNAL = "trust.journal";
const LOCK = ".trust.lock";

const Digest = z.string().regex(HOOK_DIGEST);

/** One trusted hook. Paths are absolute real paths on the daemon's host. */
export const HookTrustRecordSchema = z
  .object({
    ref: z.string().min(1),
    trustHash: Digest,
    /** The program's digest; absent for a hook with no program (`http`). */
    programDigest: Digest.optional(),
    /** The original program's real path when trusted; the definition must still point there. */
    programPath: z.string().min(1).optional(),
    /** The interpreter's or shell's absolute path, which runs the pinned copy. */
    interpreterPath: z.string().min(1).optional(),
    trustedAt: z.string(),
    /** The principal that trusted it. */
    by: z.string().min(1),
  })
  .strict();
export type HookTrustRecord = z.infer<typeof HookTrustRecordSchema>;

const CheckpointSchema = z
  .object({
    version: z.literal(1),
    seq: z.number().int().nonnegative(),
    records: z.array(HookTrustRecordSchema),
  })
  .strict();

const JournalEntrySchema = z.discriminatedUnion("op", [
  z.object({ seq: z.number().int().positive(), op: z.literal("trust"), record: HookTrustRecordSchema }).strict(),
  z
    .object({
      seq: z.number().int().positive(),
      op: z.literal("revoke"),
      ref: z.string().min(1),
      at: z.string(),
      by: z.string().min(1),
    })
    .strict(),
]);
type JournalEntry = z.infer<typeof JournalEntrySchema>;

interface TrustState {
  readonly seq: number;
  readonly records: ReadonlyMap<string, HookTrustRecord>;
  /** Whether the journal holds anything, a torn line included. */
  readonly journalUsed: boolean;
}

/** Why a hook may not run. */
export type HookUntrustedReason =
  /** No trust record: never trusted, or revoked. */
  | "untrusted"
  /** The definition, its scope or source, or its program's digest differs from what was trusted. */
  | "definition-changed"
  /** The definition's program now resolves to a different file than the one trusted. */
  | "program-moved"
  /** The original program's bytes differ from the trusted ones. */
  | "program-changed"
  /** The original program cannot be read (missing, not a file, changing while read). */
  | "program-unreadable"
  /** The pinned copy is missing, altered or no longer private. */
  | "pinned-copy-damaged";

export type HookTrustCheck =
  | {
      readonly trusted: true;
      readonly ref: string;
      readonly trustHash: string;
      /** The pinned copy to execute; absent for a hook with no program. */
      readonly program?: string | undefined;
      /** The digest the pinned copy was trusted with, which the runner checks again; with `program`. */
      readonly programDigest?: string | undefined;
      /** The interpreter or shell to run it with, by absolute path; absent when it runs directly. */
      readonly interpreter?: string | undefined;
      /** The digest of the `mcp` hook's server that the trust covers: the only one it may start. */
      readonly serverDefinition?: string | undefined;
    }
  | { readonly trusted: false; readonly ref: string; readonly reason: HookUntrustedReason };

/** A hook as the caller holds it, with what its configuration says about where it may live. */
export interface HookTrustSubjectInput {
  readonly hook: DeclaredHook;
  /** `hookCommandVariables` for the configuration the hook was loaded from. */
  readonly variables: HookCommandVariables;
  /** `hookRefusedRoots` of that configuration: neither program nor interpreter may lie inside one. */
  readonly roots: readonly HookRefusedRoot[];
}

/**
 * What trusting a hook would record (`inspect`), and what a trust request names as reviewed
 * (`HookTrustInput.reviewed`). Absent fields are absent on both sides: an `http` hook has no
 * program, and a hook that runs its program directly has no interpreter.
 */
export interface HookTrustReview {
  readonly ref: string;
  /** `hookDefinitionDigest`: the hook's scope, source and whole definition as written, and its `mcp` server's. */
  readonly definitionDigest: string;
  /** The program's real path. */
  readonly programPath?: string | undefined;
  /** The SHA-256 of the program's bytes. */
  readonly programDigest?: string | undefined;
  /** The interpreter's or shell's absolute path. */
  readonly interpreterPath?: string | undefined;
}

export interface HookTrustInput extends HookTrustSubjectInput {
  /**
   * Exactly what the owner reviewed (`inspect`): the hook's reference, definition digest,
   * program digest and interpreter path. Trust is refused unless each still matches; the
   * program's path is not compared, since the bytes pinned are what run.
   */
  readonly reviewed: HookTrustReview;
  /** The principal granting trust, recorded with it. */
  readonly by: string;
}

/**
 * The SHA-256 of the canonical JSON of a hook's scope, source and whole definition as written:
 * what a reviewer names to say which definition they looked at. For an `mcp` hook it covers the
 * digest of its server's definition too.
 */
export function hookDefinitionDigest(hook: DeclaredHook, serverDefinition?: string): string {
  return hookDigest(
    canonicalHookJson({
      version: 1,
      scope: hook.origin.scope,
      sourceId: hookSourceId(hook.origin),
      definition: hook.definition,
      ...(serverDefinition !== undefined ? { serverDefinition } : {}),
    }),
  );
}

export interface HookTrustStoreOptions {
  /** Required on Windows: the packaged first-run boundary (`windowsPrivateCopy` in the CLI). */
  privacy?: PrivateCopyBackend | undefined;
  /**
   * The digest of a catalog server's definition as it is now (`mcpServerDefinitionDigest`),
   * `undefined` when there is none. Without it no `mcp` hook is trusted.
   */
  serverDefinition?: ((server: string) => string | undefined) | undefined;
  /** The platform whose rules apply; tests only. */
  platform?: NodeJS.Platform;
  clock?: () => Date;
  /** For interpreter lookup on `PATH`; default this process's environment. */
  env?: Readonly<Record<string, string | undefined>>;
  /** Tests only. */
  realPathOf?: RealPathOf;
}

function damaged(message: string): OrreryError {
  return new OrreryError("STORE_FORMAT", `the hook trust store is damaged: ${message}; no hook in it is trusted`);
}

function refused(message: string): OrreryError {
  return new OrreryError("CONFIG_INVALID", message);
}

async function readIfPresent(path: string): Promise<string | undefined> {
  try {
    return await readFile(path, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

function readIfPresentSync(path: string): string | undefined {
  try {
    return readFileSync(path, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

function parseJson(text: string, what: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    throw damaged(`${what} is not JSON`);
  }
}

function apply(records: Map<string, HookTrustRecord>, entry: JournalEntry): void {
  if (entry.op === "trust") records.set(entry.record.ref, entry.record);
  else records.delete(entry.ref);
}

/** The state the journal's and checkpoint's text, read in that order, commit to. */
function parseState(journal: string | undefined, checkpoint: string | undefined): TrustState {
  let seq = 0;
  const records = new Map<string, HookTrustRecord>();
  if (checkpoint !== undefined) {
    const parsed = CheckpointSchema.safeParse(parseJson(checkpoint, HOOK_TRUST_FILE));
    if (!parsed.success) throw damaged(`${HOOK_TRUST_FILE} does not match its schema`);
    seq = parsed.data.seq;
    for (const record of parsed.data.records) {
      if (records.has(record.ref)) throw damaged(`${HOOK_TRUST_FILE} names ${record.ref} twice`);
      records.set(record.ref, record);
    }
  }
  // Only complete lines: a crash may have torn the last one, which was never committed.
  const lines = (journal ?? "").split("\n").slice(0, -1);
  for (const line of lines) {
    const parsed = JournalEntrySchema.safeParse(parseJson(line, HOOK_TRUST_JOURNAL));
    if (!parsed.success) throw damaged(`a line of ${HOOK_TRUST_JOURNAL} does not match its schema`);
    if (parsed.data.seq <= seq) continue;
    if (parsed.data.seq !== seq + 1) throw damaged(`${HOOK_TRUST_JOURNAL} skips from ${seq} to ${parsed.data.seq}`);
    apply(records, parsed.data);
    seq = parsed.data.seq;
  }
  return { seq, records, journalUsed: (journal ?? "") !== "" };
}

export class HookTrustStore {
  /** `<store>/hooks`. */
  readonly dir: string;
  private readonly privacy: HookPrivacy;
  private readonly rules: HookPathRules;
  private readonly clock: () => Date;
  private readonly env: Readonly<Record<string, string | undefined>> | undefined;
  private readonly realPathOf: RealPathOf | undefined;
  private readonly serverDefinition: ((server: string) => string | undefined) | undefined;

  constructor(storeDir: string, options: HookTrustStoreOptions = {}) {
    const platform = options.platform ?? process.platform;
    if (platform === "win32" && !options.privacy)
      throw new OrreryError(
        "NOT_SUPPORTED",
        "hook trust needs the native boundary that keeps its files private on Windows; without it no hook is trusted",
      );
    this.dir = join(storeDir, HOOK_TRUST_DIR);
    this.privacy = { platform, backend: options.privacy };
    this.rules = hookPathRules(platform);
    this.clock = options.clock ?? (() => new Date());
    this.env = options.env;
    this.realPathOf = options.realPathOf;
    this.serverDefinition = options.serverDefinition;
  }

  /** Every trust record, read afresh. Never writes. */
  async records(): Promise<HookTrustRecord[]> {
    const state = await this.readState();
    return [...state.records.values()].sort((a, b) => (a.ref < b.ref ? -1 : a.ref > b.ref ? 1 : 0));
  }

  /**
   * Whether `hook`, as the caller holds it, may run now, and what to run: the gate every
   * execution passes. Reads the store afresh; never writes.
   */
  async check(hook: DeclaredHook, variables: HookCommandVariables): Promise<HookTrustCheck> {
    const untrusted = (reason: HookUntrustedReason): HookTrustCheck => ({ trusted: false, ref: hook.ref, reason });
    const record = (await this.readState()).records.get(hook.ref);
    if (!record) return untrusted("untrusted");
    const mcp = hook.definition.mcp;
    const serverDefinition = mcp && this.serverDefinition?.(mcp.server);
    let hash: string;
    try {
      hash = hookTrustHash({
        origin: hook.origin,
        definition: hook.definition,
        programDigest: record.programDigest,
        interpreterPath: record.interpreterPath,
        serverDefinition,
      });
    } catch {
      // A command hook trusted as an `http` one, or the reverse; or an `mcp` hook without its server.
      return untrusted("definition-changed");
    }
    if (hash !== record.trustHash) return untrusted("definition-changed");
    const command = hook.definition.command;
    if (!command)
      return {
        trusted: true,
        ref: hook.ref,
        trustHash: hash,
        ...(serverDefinition !== undefined ? { serverDefinition } : {}),
      };
    if (record.programDigest === undefined || record.programPath === undefined) return untrusted("definition-changed");
    let real: string;
    try {
      real = await hookRealPath(expandHookWord(command.program, variables), this.rules, this.realPathOf);
    } catch {
      return untrusted("program-unreadable");
    }
    if (real !== record.programPath) return untrusted("program-moved");
    let digest: string;
    try {
      digest = (await readHookProgram(real, this.privacy.platform)).digest;
    } catch {
      return untrusted("program-unreadable");
    }
    if (digest !== record.programDigest) return untrusted("program-changed");
    const pinned = pinnedProgramPath(
      this.dir,
      record.programDigest,
      pinnedProgramExtension(record.programPath, this.privacy.platform),
    );
    if (!(await pinnedProgramIntact(pinned, record.programDigest, this.privacy)))
      return untrusted("pinned-copy-damaged");
    return {
      trusted: true,
      ref: hook.ref,
      trustHash: hash,
      program: pinned,
      programDigest: record.programDigest,
      ...(record.interpreterPath !== undefined ? { interpreter: record.interpreterPath } : {}),
    };
  }

  /**
   * `ref`'s trust record as committed now, read synchronously; `undefined` when it has none
   * (never trusted, or revoked). Never writes. A damaged store throws, as `check` does. The seam
   * an `http` send binds to at its outbound boundary (#1942): compared with the record its `check`
   * saw, with no await between this read and the request.
   */
  currentSync(ref: string): HookTrustRecord | undefined {
    const journal = readIfPresentSync(join(this.dir, HOOK_TRUST_JOURNAL));
    const checkpoint = readIfPresentSync(join(this.dir, HOOK_TRUST_FILE));
    return parseState(journal, checkpoint).records.get(ref);
  }

  /** `check` for each of `hooks`, in order. */
  async review(hooks: readonly DeclaredHook[], variables: HookCommandVariables): Promise<HookTrustCheck[]> {
    const checks: HookTrustCheck[] = [];
    for (const hook of hooks) checks.push(await this.check(hook, variables));
    return checks;
  }

  /**
   * What trusting `input.hook` would record, for the owner to review: its definition digest,
   * and its program's real path and digest and its interpreter's path. Refused as `trust`
   * refuses. Never writes.
   */
  async inspect(input: HookTrustSubjectInput): Promise<HookTrustReview> {
    const { review } = await this.locate(input);
    return review;
  }

  /**
   * Trust `input.hook` exactly as `input.reviewed` names it: check where its program and
   * interpreter really are, read the program's bytes, and refuse (`REVISION_STALE`) unless the
   * reference, definition digest, the digest of the bytes read, and the interpreter path are the
   * reviewed ones; then pin those same bytes and record the trust hash. Refuses (`CONFIG_INVALID`) a
   * program or interpreter that cannot be found or lies inside one of `input.roots`.
   */
  async trust(input: HookTrustInput): Promise<HookTrustRecord> {
    const { hook } = input;
    const { review, program, serverDefinition } = await this.locate(input);
    const reviewed = input.reviewed;
    if (!reviewed) throw refused(`trusting ${hook.ref} needs the definition and program digests that were reviewed`);
    // The program's path is shown, not compared: its bytes (pinned below) are what run.
    const keys = ["ref", "definitionDigest", "programDigest", "interpreterPath"] as const;
    const stale = keys.filter((key) => review[key] !== reviewed[key]);
    if (stale.length)
      throw new OrreryError(
        "REVISION_STALE",
        `${hook.ref} is not what was reviewed (${stale.join(", ")} differ); review it again before trusting it`,
        { ref: hook.ref, stale },
      );
    const { programPath, interpreterPath } = review;
    const record: HookTrustRecord = {
      ref: hook.ref,
      trustHash: hookTrustHash({
        origin: hook.origin,
        definition: hook.definition,
        programDigest: program?.digest,
        interpreterPath,
        serverDefinition,
      }),
      ...(program ? { programDigest: program.digest, programPath } : {}),
      ...(interpreterPath !== undefined ? { interpreterPath } : {}),
      trustedAt: this.clock().toISOString(),
      by: input.by,
    };
    HookTrustRecordSchema.parse(record);
    await this.mutate(async (seq) => {
      // The copy is durable before the record that names it; it is the bytes compared above.
      if (program && programPath !== undefined) await pinHookProgram(this.dir, program, programPath, this.privacy);
      return { seq, op: "trust", record };
    });
    return record;
  }

  /** Where `input.hook`'s program and interpreter really are, the program's bytes, and its server's digest. */
  private async locate(input: HookTrustSubjectInput): Promise<{
    review: HookTrustReview;
    program?: Awaited<ReturnType<typeof readHookProgram>> | undefined;
    serverDefinition?: string | undefined;
  }> {
    const { hook } = input;
    const mcp = hook.definition.mcp;
    const serverDefinition = mcp && this.serverDefinition?.(mcp.server);
    if (mcp && serverDefinition === undefined)
      throw refused(`the hook's MCP server '${mcp.server}' is not in the capability catalog`);
    const command = hook.definition.command;
    let program: Awaited<ReturnType<typeof readHookProgram>> | undefined;
    let programPath: string | undefined;
    let interpreterPath: string | undefined;
    if (command) {
      programPath = await this.located("program", () =>
        hookRealPath(expandHookWord(command.program, input.variables), this.rules, this.realPathOf),
      );
      const interpreter = command.interpreter ?? command.shell;
      if (interpreter !== undefined)
        interpreterPath = await this.located("interpreter", () =>
          resolveHookInterpreter(expandHookWord(interpreter, input.variables), {
            rules: this.rules,
            ...(this.env ? { env: this.env } : {}),
            ...(this.realPathOf ? { realPathOf: this.realPathOf } : {}),
          }),
        );
      await this.outsideRoots(input.roots, [
        ["program", programPath],
        ...(interpreterPath !== undefined ? [["interpreter", interpreterPath] as const] : []),
      ]);
      program = await readHookProgram(programPath, this.privacy.platform);
    }
    return {
      review: {
        ref: hook.ref,
        definitionDigest: hookDefinitionDigest(hook, serverDefinition),
        ...(program ? { programPath, programDigest: program.digest } : {}),
        ...(interpreterPath !== undefined ? { interpreterPath } : {}),
      },
      program,
      serverDefinition,
    };
  }

  /** End trust in `ref`. False when it was not trusted. The pinned copy is kept. */
  async revoke(ref: string, by: string): Promise<boolean> {
    let revoked = false;
    await this.mutate((seq, state) => {
      if (!state.records.has(ref)) return Promise.resolve(undefined);
      revoked = true;
      return Promise.resolve({ seq, op: "revoke", ref, at: this.clock().toISOString(), by });
    });
    return revoked;
  }

  private async located(key: "program" | "interpreter", resolve: () => Promise<string>): Promise<string> {
    try {
      return await resolve();
    } catch (error) {
      if (error instanceof HookPathError) throw refused(`the hook's ${key} cannot be found: ${error.message}`);
      throw error;
    }
  }

  private async outsideRoots(
    roots: readonly HookRefusedRoot[],
    paths: readonly (readonly ["program" | "interpreter", string])[],
  ): Promise<void> {
    for (const root of roots) {
      let real: string;
      try {
        real = await hookRealPath(root.path, this.rules, this.realPathOf);
      } catch (error) {
        if (!(error instanceof HookPathError)) throw error;
        throw refused(`the real path of ${root.source} cannot be found, so the hook cannot be shown to lie outside it`);
      }
      for (const [key, path] of paths)
        if (hookPathContains(real, path, this.rules))
          throw refused(
            `the hook's ${key} is inside ${root.source}, which agents can write; keep hook programs where no agent can write`,
          );
    }
  }

  /** The state as committed: the journal first, then the checkpoint. */
  private async readState(): Promise<TrustState> {
    const journal = await readIfPresent(join(this.dir, HOOK_TRUST_JOURNAL));
    const checkpoint = await readIfPresent(join(this.dir, HOOK_TRUST_FILE));
    return parseState(journal, checkpoint);
  }

  /** One change under the lock, committed by its journal line and then checkpointed. */
  private async mutate(change: (seq: number, state: TrustState) => Promise<JournalEntry | undefined>): Promise<void> {
    // The store's directory may not exist yet on a first trust; `hooks` under it is made private.
    await mkdir(join(this.dir, ".."), { recursive: true });
    await privateHookDirectory(this.dir, this.privacy);
    await withFileLock(join(this.dir, LOCK), async (stillHeld) => {
      let state = await this.readState();
      if (state.journalUsed) {
        // Fold what is committed (and drop a torn tail) before appending anything after it.
        await this.checkpoint(state.seq, state.records);
        state = { ...state, journalUsed: false };
      }
      const entry = await change(state.seq + 1, state);
      if (!entry) return;
      await stillHeld();
      await this.append(entry);
      const records = new Map(state.records);
      apply(records, entry);
      await this.checkpoint(entry.seq, records);
    });
  }

  /** Append and flush one journal line: the commit point. */
  private async append(entry: JournalEntry): Promise<void> {
    const path = join(this.dir, HOOK_TRUST_JOURNAL);
    const existed = (await readIfPresent(path)) !== undefined;
    const handle = await open(path, "a", 0o600);
    try {
      await handle.writeFile(`${JSON.stringify(entry)}\n`);
      await handle.sync();
    } finally {
      await handle.close();
    }
    if (!existed) await syncDirectory(this.dir);
  }

  /** Publish `records` at `seq` as the checkpoint, durably, then empty the journal. */
  private async checkpoint(seq: number, records: ReadonlyMap<string, HookTrustRecord>): Promise<void> {
    const sorted = [...records.values()].sort((a, b) => (a.ref < b.ref ? -1 : a.ref > b.ref ? 1 : 0));
    await this.publish(HOOK_TRUST_FILE, `${JSON.stringify({ version: 1, seq, records: sorted }, null, 2)}\n`);
    await this.publish(HOOK_TRUST_JOURNAL, "");
  }

  /** Replace `name` in the store's directory with `text`: new file, flushed, renamed, directory flushed. */
  private async publish(name: string, text: string): Promise<void> {
    const tmp = join(this.dir, `.${name}.${randomUUID()}.tmp`);
    const handle = await open(tmp, "wx", 0o600);
    try {
      await handle.writeFile(text);
      await handle.sync();
    } finally {
      await handle.close();
    }
    await replaceFile(tmp, join(this.dir, name));
    await syncDirectory(this.dir);
  }
}

/** The trust store of the store at `storeDir`. Refused on Windows without `options.privacy`. */
export function openHookTrustStore(storeDir: string, options: HookTrustStoreOptions = {}): HookTrustStore {
  return new HookTrustStore(storeDir, options);
}
