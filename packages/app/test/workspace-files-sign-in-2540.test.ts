/**
 * The app signs in again by itself so that workspace files work (#2540): `renewForFiles` against a
 * stand-in server and daemon, stopped at every step it takes. `workspace-files-live-2540.test.ts`
 * runs the same against the real command line and a real daemon.
 */
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import {
  assertRemoteCommand,
  pinState,
  type RemoteResult,
  type SecretCipher,
  type SshTunnel,
  type SshTunnelOptions,
  tunnelKeyIdentity,
  TunnelRefusal,
  type TunnelState,
} from "@orrery/protocol/remote-access";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type CredentialRecord, MAX_UNSETTLED_ATTEMPTS, SignInAttempts } from "../src/main/remote-credentials.js";
import {
  type FilesRenewalContext,
  type GrantsAnswer,
  RemoteProfiles,
  type RemoteProfilesDeps,
} from "../src/main/remote-profiles.js";
import { replaces, runForList, WorkspaceFilesNotes } from "../src/main/workspace-files-sign-in.js";

/** Every step that lasts, on this computer or on the server, asks here first and tells afterwards. */
const steps = vi.hoisted(() => ({ at: (_step: string): void => undefined }));
vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  const about = (path: unknown) => String(path).replace(/^.*[\\/]/, "");
  const lasting = <A extends unknown[]>(verb: string, path: (args: A) => unknown, run: (...args: A) => void) => {
    return (...args: A) => {
      steps.at(`before ${verb} ${about(path(args))}`);
      run(...args);
      steps.at(`after ${verb} ${about(path(args))}`);
    };
  };
  const watched = {
    ...fs,
    renameSync: lasting("writing", (args: [string, string]) => args[1], fs.renameSync),
    rmSync: lasting("removing", (args: Parameters<typeof fs.rmSync>) => args[0], fs.rmSync),
  };
  return { ...watched, default: watched };
});

const DAY = 24 * 3600_000;
const VERSION = "0.9.3";
const cipher: SecretCipher = {
  isEncryptionAvailable: () => true,
  encryptString: (value) => Buffer.from(`sealed:${Buffer.from(value).toString("base64")}`),
  decryptString: (value) => Buffer.from(value.toString().replace(/^sealed:/, ""), "base64").toString(),
};

interface Credential {
  id: string;
  token: string;
  principal: string;
  preset: string;
  label?: string;
  expiresAt: string;
  revokedAt?: string;
  permissions: string[];
}

/** The server: Orrery's command line, and the daemon that reads the same credentials. */
class Host {
  readonly credentials: Credential[] = [];
  readonly commands: string[][] = [];
  /** Its command line knows `files.read`, and gives it to the presets that hold it. */
  givesFiles = false;
  /** Permissions its presets hold besides. */
  extra: string[] = ["orrery.gates"];
  runs = "all";
  workspaceId = "2c7bf988-cf11-4f6d-9b36-77a4a7bf714f";
  /** How the daemon answers about this credential instead. */
  says: (credential: Credential) => GrantsAnswer | undefined = () => undefined;
  private count = 0;

  run(command: readonly string[]): RemoteResult {
    this.commands.push([...command]);
    const [, , sub, subject] = command;
    const flag = (name: string) => (command.includes(name) ? command[command.indexOf(name) + 1] : undefined);
    if (sub === "issue") {
      const id = `cred${String(++this.count).padStart(8, "0")}`;
      const preset = flag("--preset")!;
      const files = this.givesFiles && preset !== "viewer";
      const made: Credential = {
        id,
        token: `orca1.${id}.secretsecretsecret${this.count}`,
        principal: subject!,
        preset,
        label: flag("--label")!,
        expiresAt: flag("--expires-at")!,
        permissions: [
          ...(preset === "viewer" ? ["orrery.read"] : ["orrery.read", "orrery.write", ...this.extra]),
          ...(files ? ["files.read"] : []),
        ],
      };
      this.credentials.push(made);
      const { token, permissions: _, ...credential } = made;
      return ok({ token, credential: { ...credential, ...(files ? { filePermissions: ["files.read"] } : {}) } });
    }
    if (sub === "list") return ok(this.credentials.map(({ token: _, ...credential }) => credential));
    if (sub === "revoke") {
      const found = this.credentials.find(({ id }) => id === command[command.indexOf("--") + 1]);
      if (!found || found.revokedAt)
        return { code: 1, stdout: "", serverLines: ["error [CONFIG_INVALID]: no live credential has that id"] };
      found.revokedAt = new Date().toISOString();
      return ok({ id: found.id, revoked: true });
    }
    return { code: 1, stdout: "", serverLines: [`error: ${sub} is no command`] };
  }

  /** What the daemon says about a bearer token. */
  answer(token: string | undefined): GrantsAnswer {
    const found = this.credentials.find((credential) => credential.token === token && !credential.revokedAt);
    if (!found) return { verdict: "refused" };
    return (
      this.says(found) ?? {
        verdict: "accepted",
        workspaceId: this.workspaceId,
        grants: { permissions: found.permissions, runs: this.runs, workflows: "*" },
      }
    );
  }
  live(): string[] {
    return this.credentials.filter(({ revokedAt }) => !revokedAt).map(({ id }) => id);
  }
  ran(sub?: string): string[][] {
    return this.commands.filter((command) => sub === undefined || command[2] === sub);
  }
}
const ok = (value: unknown): RemoteResult => ({ code: 0, stdout: JSON.stringify(value, null, 2), serverLines: [] });

class Tunnel {
  stateNow: TunnelState = { phase: "starting" };
  pinnedKeys: string | undefined;
  hostKeyFingerprint = "SHA256:fakeHostKey";
  constructor(
    readonly options: SshTunnelOptions,
    private readonly host: Host,
  ) {}
  get state(): TunnelState {
    return this.stateNow;
  }
  async open(): Promise<string> {
    const pins = this.options.knownHostsFile;
    if (pinState(pins) === "none") {
      if (this.options.pinnedOnly) throw new TunnelRefusal("host-key-missing");
      mkdirSync(dirname(pins), { recursive: true });
      writeFileSync(pins, "orrery-lab ssh-ed25519 AAAAFIRSTUSE\n");
    }
    const keys = tunnelKeyIdentity(pins, this.options.profile.jump !== undefined);
    if (this.options.expectKeys !== undefined && keys !== this.options.expectKeys)
      throw new TunnelRefusal("host-key-changed");
    this.pinnedKeys = keys;
    this.stateNow = { phase: "open", localPort: 41000 };
    return "http://127.0.0.1:41000";
  }
  private run(command: readonly string[]): RemoteResult {
    if (this.stateNow.phase !== "open") throw new TunnelRefusal("closed");
    // What the real one does before ssh is started: no word that a shell reads as anything else.
    assertRemoteCommand(command);
    steps.at(`before auth ${command[2]}`);
    const result = this.host.run(command);
    steps.at(`after auth ${command[2]}`);
    return result;
  }
  async exec(command: readonly string[]): Promise<RemoteResult> {
    await Promise.resolve();
    const result = this.run(command);
    // As the real one: the start of a long answer.
    return { ...result, stdout: result.stdout.slice(0, 64 * 1024) };
  }
  async runOnce(command: readonly string[]): Promise<RemoteResult> {
    await this.open();
    try {
      return await this.exec(command);
    } finally {
      await this.close();
    }
  }
  execStreaming(command: readonly string[], onLine: (stream: "stdout" | "stderr", line: string) => void) {
    const exit = (async () => {
      await Promise.resolve();
      try {
        const result = this.run(command);
        for (const line of result.stdout.split("\n")) onLine("stdout", line);
        return { kind: "exited" as const, code: result.code };
      } catch {
        return { kind: "lost" as const };
      }
    })();
    return { exit, kill: () => undefined };
  }
  async close(): Promise<void> {
    this.stateNow = { phase: "closed" };
  }
}

const dirs: string[] = [];
afterEach(() => {
  steps.at = () => undefined;
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/** A profile that this app signed in before the server knew `files.read`, and what it runs on since. */
async function signedInBefore(
  save: { readOnly?: boolean; owner?: boolean; serverConfig?: string } = {},
  extra: Partial<RemoteProfilesDeps> = {},
) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-files-sign-in-"));
  dirs.push(dir);
  const host = new Host();
  const clock = { now: Date.now() };
  const start = (hostname = "Casey's PC") =>
    new RemoteProfiles({
      dir,
      cipher,
      hostname,
      now: () => clock.now,
      tunnel: (options) => new Tunnel(options, host) as unknown as SshTunnel,
      verify: async (_connect, _url, token) => {
        const { grants: _, ...answer } = host.answer(token);
        return answer;
      },
      verifyGrants: async (_connect, _url, token) => {
        steps.at("before asking the daemon");
        return host.answer(token);
      },
      ...extra,
    });
  const app = start();
  app.save({ name: "Lab", destination: "casey@lab", ...save });
  await (await app.open("lab")).release();
  host.givesFiles = true;
  host.commands.length = 0;
  const context = (over: Partial<FilesRenewalContext> = {}): FilesRenewalContext => ({
    daemonVersion: VERSION,
    mayGoOn: () => true,
    handOver: async () => (steps.at("before the hand-over"), true),
    ...over,
  });
  const record = () =>
    JSON.parse(
      readFileSync(join(dir, "credentials", save.owner ? "lab--owner.json" : "lab.json"), "utf8"),
    ) as CredentialRecord;
  /** The credentials in the keychain-backed store. */
  const slots = () => readdirSync(join(dir, "credentials", "vault")).filter((name) => name.endsWith(".credential"));
  const notes = () => {
    try {
      return JSON.parse(readFileSync(join(dir, "workspace-files.json"), "utf8")) as {
        profiles: Record<string, { cannot?: object }>;
      };
    } catch {
      return { profiles: {} };
    }
  };
  /** The sign-ins whose outcome is not settled. */
  const unsettled = () => new SignInAttempts(dir).of("lab");
  return { dir, host, clock, app, start, context, record, slots, notes, unsettled };
}

describe("signing in again for workspace files", () => {
  it.each([
    [{}, "client"],
    [{ owner: true }, "owner"],
  ])(
    "has the server issue the same sign-in with the permission, then revokes the old one (%o)",
    async (save, preset) => {
      const { app, host, context, record, slots, unsettled, clock } = await signedInBefore(save);
      const lease = await app.open("lab");
      const before = lease.auth.read();
      const [old] = host.credentials;
      const revoked: boolean[] = [];
      const moved = vi.fn(async () => {
        // The stream moves with the new credential in place, and the old one is still good.
        expect(lease.auth.read()).not.toBe(before);
        revoked.push(old!.revokedAt !== undefined);
        return true;
      });
      await expect(app.renewForFiles("lab", context({ handOver: moved }))).resolves.toBe("renewed");
      expect(moved).toHaveBeenCalledOnce();
      expect(revoked).toEqual([false]);

      const [, renewed] = host.credentials;
      expect(host.live()).toEqual([renewed!.id]);
      expect(lease.auth.read()).toBe(renewed!.token);
      expect(renewed).toMatchObject({ preset, principal: old!.principal });
      expect(renewed!.permissions).toContain("files.read");
      // The words on the server, in order. All of them passed `assertRemoteCommand`.
      expect(host.commands).toEqual([
        [
          "orrery",
          "auth",
          "issue",
          old!.principal,
          "--preset",
          preset,
          "--expires-at",
          new Date(clock.now + 90 * DAY).toISOString(),
          "--label",
          expect.stringMatching(/^orrery-app-lab-[0-9a-f]{16}$/),
          "--json",
        ],
        ["orrery", "auth", "revoke", "--json", "--", old!.id],
      ]);
      expect(record()).toEqual({
        version: 1,
        current: {
          credentialId: renewed!.id,
          principal: old!.principal,
          expiresAt: renewed!.expiresAt,
          issuedAt: expect.any(String),
          slot: expect.any(String),
          target: expect.any(Object),
          workspaceId: host.workspaceId,
        },
      });
      expect(slots()).toHaveLength(1);
      expect(unsettled()).toEqual([]);
      await lease.release();
    },
  );

  it("asks through the profile's own command and workspace config", async () => {
    const { app, host, context, clock } = await signedInBefore({ serverConfig: "/srv/orrery/orrery.yaml" });
    const lease = await app.open("lab");
    // The answer to one was lost: the list is asked the same way.
    stop({ step: "after auth issue" });
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-now");
    steps.at = () => undefined;
    clock.now += 60_000;
    await expect(app.renewForFiles("lab", context())).resolves.toBe("renewed");
    expect(host.ran("list")).toEqual([["orrery", "auth", "list", "--config", "/srv/orrery/orrery.yaml", "--json"]]);
    for (const command of [...host.ran("issue"), ...host.ran("revoke")])
      expect(command.join(" ")).toContain(" --config /srv/orrery/orrery.yaml --json");
    await lease.release();
  });

  it("keeps the principal after this computer was renamed", async () => {
    const { start, host, context } = await signedInBefore();
    const app = start("Another name");
    const lease = await app.open("lab");
    await expect(app.renewForFiles("lab", context())).resolves.toBe("renewed");
    expect(host.credentials[1]!.principal).toBe(host.credentials[0]!.principal);
    await lease.release();
  });

  it("asks nothing more once the sign-in holds the permission", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    await app.renewForFiles("lab", context());
    host.commands.length = 0;
    await expect(app.renewForFiles("lab", context())).resolves.toBe("held");
    expect(host.commands).toEqual([]);
    await lease.release();
  });

  it("is one sign-in for everyone who asks at once, and a connect meanwhile waits for it", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    let go = () => {};
    const held = new Promise<void>((resolve) => (go = resolve));
    const handOver = async () => (await held, true);
    const both = [app.renewForFiles("lab", context({ handOver })), app.renewForFiles("lab", context({ handOver }))];
    await vi.waitFor(() => expect(host.ran("issue")).toHaveLength(1));
    // Nothing edits or removes the profile under it.
    expect(() => app.save({ id: "lab", name: "Lab", destination: "elsewhere" })).toThrow();
    expect(() => app.forgetHostKey("lab")).toThrow();
    await expect(app.remove("lab")).rejects.toThrow();
    let opened = false;
    const second = app.open("lab").then((next) => ((opened = true), next));
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(opened).toBe(false);
    go();
    await expect(Promise.all(both)).resolves.toEqual(["renewed", "renewed"]);
    const other = await second;
    expect(other.auth.read()).toBe(host.credentials[1]!.token);
    expect(host.ran("issue")).toHaveLength(1);
    await other.release();
    await lease.release();
  });

  it("waits with a Linux keyring, and the leases have the new credential before the old one goes", async () => {
    const seal = (value: string) => Buffer.from(`v11${Buffer.from(value).toString("base64")}`);
    const blocking = () => {
      throw new Error("a synchronous safeStorage call on Linux");
    };
    const { app, host, context } = await signedInBefore(
      {},
      {
        platform: "linux",
        cipher: {
          isEncryptionAvailable: blocking,
          encryptString: blocking,
          decryptString: blocking,
          getSelectedStorageBackend: () => "gnome_libsecret",
          isAsyncEncryptionAvailable: async () => true,
          encryptStringAsync: async (value) => seal(value),
          decryptStringAsync: async (value) => ({
            result: Buffer.from(value.subarray(3).toString(), "base64").toString(),
            shouldReEncrypt: false,
          }),
        },
      },
    );
    const lease = await app.open("lab");
    const handOver = async () => host.answer(lease.auth.read()).grants!.permissions.includes("files.read");
    await expect(app.renewForFiles("lab", context({ handOver }))).resolves.toBe("renewed");
    expect(host.live()).toEqual([host.credentials[1]!.id]);
    expect(lease.auth.read()).toBe(host.credentials[1]!.token);
    await lease.release();
  });
});

/** Stop at one step: the `nth`, or the first with this name. `dies`: nothing after it happens either. */
function stop({ nth, step, dies = false, watch }: { nth?: number; step?: string; dies?: boolean; watch?: () => void }) {
  const state = { count: 0, stoppedAt: undefined as string | undefined };
  steps.at = (name) => {
    if (state.stoppedAt !== undefined && dies) throw new Error("the app is gone");
    watch?.();
    // A write that is over did not fail. Only the end of the app comes right after it.
    if (!dies && name.startsWith("after writing")) return;
    state.count += 1;
    if (state.stoppedAt !== undefined || (nth === undefined ? name !== step : state.count !== nth)) return;
    state.stoppedAt = name;
    throw new Error(`stopped at: ${name}`);
  };
  return state;
}

describe("a sign-in that is stopped", () => {
  /** What must have been stopped at for the two tests below to have tested anything. */
  const CROSSED = [
    "before writing sign-in-attempts.json",
    "before auth issue",
    "after auth issue",
    "before writing lab.json",
    "before asking the daemon",
    "before the hand-over",
    "before auth revoke",
    "after auth revoke",
  ];

  it("by the end of the app, at any step, leaves one that works and nothing the next try does not revoke", async () => {
    const crossed = new Set<string>();
    for (let nth = 1; ; nth += 1) {
      const { app, start, host, context, clock, slots, unsettled } = await signedInBefore();
      const lease = await app.open("lab");
      const state = stop({
        nth,
        dies: true,
        watch: () => expect(host.answer(lease.auth.read()).verdict).toBe("accepted"),
      });
      await app.renewForFiles("lab", context());
      steps.at = () => undefined;
      if (state.stoppedAt === undefined) break;
      const where = `step ${nth}, ${state.stoppedAt}`;
      crossed.add(state.stoppedAt);

      // Started again: the profile connects with what is on record, without a new sign-in.
      const issued = host.ran("issue").length;
      const again = start();
      const next = await again.open("lab");
      expect(host.answer(next.auth.read()).verdict, where).toBe("accepted");
      expect(host.ran("issue").length, where).toBe(issued);
      expect(["renewed", "held"], where).toContain(await again.renewForFiles("lab", context()));
      const now = next.auth.read();
      expect(host.answer(now).grants!.permissions, where).toContain("files.read");
      expect(host.live(), where).toEqual([host.credentials.find(({ token }) => token === now)!.id]);
      // Once no lost request can still arrive, nothing is left to look for.
      clock.now += 11 * 60_000;
      await again.renewForFiles("lab", context());
      expect(unsettled(), where).toEqual([]);
      expect(slots(), where).toHaveLength(1);
      await next.release();
    }
    expect([...crossed]).toEqual(expect.arrayContaining([...CROSSED, "after writing lab.json"]));
  });

  it("by one failure, at any step, goes on with one that works, and the next try finishes", async () => {
    const crossed = new Set<string>();
    for (let nth = 1; ; nth += 1) {
      const { app, host, context, clock, unsettled } = await signedInBefore();
      const lease = await app.open("lab");
      const watch = () => expect(host.answer(lease.auth.read()).verdict).toBe("accepted");
      const state = stop({ nth, watch });
      await app.renewForFiles("lab", context());
      steps.at = () => undefined;
      if (state.stoppedAt === undefined) break;
      const where = `step ${nth}, ${state.stoppedAt}`;
      crossed.add(state.stoppedAt);
      watch();
      expect(["renewed", "held"], where).toContain(await app.renewForFiles("lab", context()));
      const now = lease.auth.read();
      expect(host.answer(now).grants?.permissions, where).toContain("files.read");
      expect(host.live(), where).toEqual([host.credentials.find(({ token }) => token === now)!.id]);
      clock.now += 11 * 60_000;
      await app.renewForFiles("lab", context());
      expect(unsettled(), where).toEqual([]);
      await lease.release();
    }
    expect([...crossed]).toEqual(expect.arrayContaining(CROSSED));
  });

  it("issues nothing more when the server cannot say what an earlier try left there", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    stop({ step: "after auth issue" });
    await app.renewForFiles("lab", context());
    const [first, lost] = host.live();
    expect(lost).toBeDefined();
    stop({ step: "before auth list" });
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-now");
    expect(host.live()).toEqual([first, lost]);
    steps.at = () => undefined;
    await expect(app.renewForFiles("lab", context())).resolves.toBe("renewed");
    expect(host.live()).toEqual([host.credentials[2]!.id]);
    await lease.release();
  });

  it("revokes only the credential that carries its own label", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    stop({ step: "after auth issue" });
    await app.renewForFiles("lab", context());
    steps.at = () => undefined;
    // The person's own, for the same principal and with the readable part of the label.
    const { label } = host.credentials[1]!;
    host.credentials.push(
      { ...host.credentials[1]!, id: "personsown01", token: "orca1.personsown01.x", label: "orrery-app-lab" },
      { ...host.credentials[1]!, id: "personsown02", token: "orca1.personsown02.x", label: `${label}x` },
    );
    await expect(app.renewForFiles("lab", context())).resolves.toBe("renewed");
    expect(host.live()).toEqual(["personsown01", "personsown02", host.credentials.at(-1)!.id]);
    await lease.release();
  });

  it("finds its credential in a list longer than a command's ordinary answer", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    const old = Array.from({ length: 1000 }, (_, n) => ({
      ...host.credentials[0]!,
      id: `gone${String(n).padStart(8, "0")}`,
      token: `gone${n}`,
      revokedAt: new Date(0).toISOString(),
    }));
    host.credentials.unshift(...old);
    stop({ step: "after auth issue" });
    await app.renewForFiles("lab", context());
    steps.at = () => undefined;
    expect(JSON.stringify(host.credentials).length).toBeGreaterThan(64 * 1024);
    await expect(app.renewForFiles("lab", context())).resolves.toBe("renewed");
    expect(host.live()).toEqual([host.credentials.at(-1)!.id]);
    await lease.release();
  });

  it("goes no further once the connection changes, before anything is issued and before the switch", async () => {
    const { app, host, context, slots, unsettled } = await signedInBefore();
    const lease = await app.open("lab");
    const before = lease.auth.read();
    await expect(app.renewForFiles("lab", context({ mayGoOn: () => false }))).resolves.toBe("not-now");
    expect(host.commands).toEqual([]);
    const mayGoOn = vi.fn().mockReturnValueOnce(true).mockReturnValue(false);
    await expect(app.renewForFiles("lab", context({ mayGoOn }))).resolves.toBe("not-now");
    expect(lease.auth.read()).toBe(before);
    // The one that was issued is taken back, and the next try asks for another.
    expect(host.live()).toEqual([host.credentials[0]!.id]);
    expect(unsettled()).toEqual([]);
    expect(slots()).toHaveLength(1);
    await expect(app.renewForFiles("lab", context())).resolves.toBe("renewed");
    expect(host.live()).toEqual([host.credentials[2]!.id]);
    await lease.release();
  });

  it("leaves the old one alive while the stream still hangs on it, for the next connect to revoke", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    await expect(app.renewForFiles("lab", context({ handOver: async () => false }))).resolves.toBe("renewed");
    expect(host.live()).toHaveLength(2);
    expect(host.answer(lease.auth.read()).grants!.permissions).toContain("files.read");
    await lease.release();
    await (await app.open("lab")).release();
    expect(host.live()).toEqual([host.credentials[1]!.id]);
  });

  it("keeps the old one when the daemon does not answer about the new one", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    const before = lease.auth.read();
    host.says = ({ permissions }) => (permissions.includes("files.read") ? { verdict: "unknown" } : undefined);
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-now");
    expect(lease.auth.read()).toBe(before);
    host.says = () => undefined;
    expect(host.live()).toEqual([host.credentials[0]!.id]);
    await expect(app.renewForFiles("lab", context())).resolves.toBe("renewed");
    expect(host.live()).toEqual([host.credentials[2]!.id]);
    await lease.release();
  });

  /** What the daemon says of the one that is issued for files, and why it must never be used. */
  const UNFIT: [string, (host: Host) => void][] = [
    [
      "runs another set of workflows",
      (host) => (host.says = (c) => (reads(c) ? given(host, c, ["nightly"]) : undefined)),
    ],
    ["holds less than the one in use", (host) => (host.extra = [])],
    ["may do more than read files", (host) => host.extra.push("orrery.admin")],
  ];
  const reads = ({ permissions }: Credential) => permissions.includes("files.read");
  const given = (host: Host, { permissions }: Credential, workflows: "*" | string[]): GrantsAnswer => ({
    verdict: "accepted",
    workspaceId: host.workspaceId,
    grants: { permissions, runs: host.runs, workflows },
  });

  it.each(UNFIT)(
    "never switches to one that %s, wherever the app ends and however it connects then",
    async (_, change) => {
      const crossed = new Set<string>();
      for (let nth = 1; ; nth += 1) {
        const { app, start, host, context, clock, record, slots, unsettled } = await signedInBefore();
        change(host);
        const lease = await app.open("lab");
        const before = lease.auth.read();
        const [old] = host.credentials;
        const state = stop({
          nth,
          dies: true,
          // Nothing an ordinary connect, also an older app's, would switch to.
          watch: () => expect(record().next).toBeUndefined(),
        });
        await app.renewForFiles("lab", context());
        steps.at = () => undefined;
        if (state.stoppedAt === undefined) break;
        const where = `step ${nth}, ${state.stoppedAt}`;
        crossed.add(state.stoppedAt);

        const again = start();
        clock.now += 11 * 60_000;
        const next = await again.open("lab");
        expect(next.auth.read(), where).toBe(before);
        expect(record(), where).toMatchObject({ current: { credentialId: old!.id } });
        expect(host.live(), where).toEqual([old!.id]);
        expect(unsettled(), where).toEqual([]);
        expect(slots(), where).toHaveLength(1);
        await next.release();
      }
      expect([...crossed]).toEqual(
        expect.arrayContaining(["after auth issue", "before asking the daemon", "before auth revoke"]),
      );
    },
  );

  it("leaves what an ordinary sign-in staged to the next connect, which switches to it", async () => {
    const { app, start, host, context, clock, record } = await signedInBefore();
    clock.now += 70 * DAY;
    host.says = ({ id }) => (id === host.credentials[1]?.id ? { verdict: "unknown" } : undefined);
    const lease = await app.open("lab");
    const staged = host.credentials[1]!;
    expect(record().next).toMatchObject({ credentialId: staged.id });
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-now");
    expect(host.ran("issue")).toHaveLength(1);
    await lease.release();
    host.says = () => undefined;
    const next = await start().open("lab");
    expect(next.auth.read()).toBe(staged.token);
    expect(host.live()).toEqual([staged.id]);
    await next.release();
  });

  it("is still revoked when the profile is removed", async () => {
    const { app, host, context, notes } = await signedInBefore();
    const lease = await app.open("lab");
    stop({ step: "after auth issue" });
    await app.renewForFiles("lab", context());
    steps.at = () => undefined;
    await lease.release();
    expect(host.live()).toHaveLength(2);
    await expect(app.remove("lab")).resolves.toBe("revoked");
    expect(host.live()).toEqual([]);
    expect(notes().profiles).toEqual({});
  });

  it("says that the server was not reached when a removal could not look for it", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    stop({ step: "after auth issue" });
    await app.renewForFiles("lab", context());
    await lease.release();
    stop({ step: "before auth list" });
    await expect(app.remove("lab")).resolves.toBe("not-reached");
    expect(host.live()).toHaveLength(1);
  });

  it("gives up after many tries whose credentials nobody could find out about", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    for (let n = 0; n < MAX_UNSETTLED_ATTEMPTS + 1; n += 1) {
      stop({ step: "before auth issue" });
      await expect(app.renewForFiles("lab", context())).resolves.toBe("not-now");
    }
    expect(host.ran("issue")).toHaveLength(0);
    steps.at = () => undefined;
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-now");
    expect(host.ran("issue")).toHaveLength(0);
    await lease.release();
  });
});

describe("a sign-in that is not the app's to replace, or not wide enough by choice", () => {
  it("leaves an imported credential alone", async () => {
    const { app, host, context } = await signedInBefore();
    await app.importCredential("lab", host.credentials[0]!.token);
    const lease = await app.open("lab");
    host.commands.length = 0;
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-ours");
    expect(host.commands).toEqual([]);
    expect(lease.auth.read()).toBe(host.credentials[0]!.token);
    await lease.release();
  });

  it("leaves a credential alone that no record says it issued", async () => {
    const { app, host, dir, context, record } = await signedInBefore();
    const lease = await app.open("lab");
    const { current, ...rest } = record();
    writeFileSync(
      join(dir, "credentials", "lab.json"),
      JSON.stringify({ ...rest, imported: { slot: current!.slot, target: current!.target } }),
    );
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-ours");
    rmSync(join(dir, "credentials", "lab.json"));
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-ours");
    expect(host.commands).toEqual([]);
    await lease.release();
  });

  it("keeps a read-only profile read only", async () => {
    const { app, host, context } = await signedInBefore({ readOnly: true });
    const lease = await app.open("lab");
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-in-preset");
    expect(host.commands).toEqual([]);
    expect(host.answer(lease.auth.read()).grants!.permissions).toEqual(["orrery.read"]);
    await lease.release();
  });

  it("does nothing without an open connection, or for a profile that is not there", async () => {
    const { app, host, context } = await signedInBefore();
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-now");
    await expect(app.renewForFiles("nowhere", context())).resolves.toBe("not-now");
    expect(host.commands).toEqual([]);
  });

  it("does not follow a daemon that another workspace answers for", async () => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    host.workspaceId = "00000000-cf11-4f6d-9b36-77a4a7bf714f";
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-now");
    expect(host.commands).toEqual([]);
    await lease.release();
  });
});

describe("a server that does not give the permission", () => {
  it("is asked once for each daemon version, and what it issued is revoked", async () => {
    const { app, start, host, context, notes } = await signedInBefore();
    host.givesFiles = false;
    const lease = await app.open("lab");
    const before = lease.auth.read();
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-offered");
    expect(host.ran("issue")).toHaveLength(1);
    expect(host.live()).toEqual([host.credentials[0]!.id]);
    expect(lease.auth.read()).toBe(before);
    expect(notes().profiles.lab).toEqual({ cannot: { target: expect.any(Object), daemonVersion: VERSION } });
    await lease.release();

    // Also after the app started again.
    const again = start();
    const next = await again.open("lab");
    await expect(again.renewForFiles("lab", context())).resolves.toBe("not-offered");
    expect(host.ran("issue")).toHaveLength(1);
    // An updated server is asked again.
    host.givesFiles = true;
    await expect(again.renewForFiles("lab", context({ daemonVersion: "0.9.4" }))).resolves.toBe("renewed");
    expect(host.live()).toEqual([host.credentials[2]!.id]);
    await next.release();
  });

  it("keeps trying to revoke what it issued instead", async () => {
    const { app, host, context } = await signedInBefore();
    host.givesFiles = false;
    const lease = await app.open("lab");
    stop({ step: "before auth revoke" });
    await expect(app.renewForFiles("lab", context())).resolves.toBe("not-offered");
    steps.at = () => undefined;
    expect(host.live()).toHaveLength(2);
    await app.renewForFiles("lab", context());
    expect(host.live()).toEqual([host.credentials[0]!.id]);
    await lease.release();
  });

  it.each<[string, (host: Host) => void]>([
    ["holds less than the one in use", (host) => (host.extra = [])],
    ["may do more than read files", (host) => host.extra.push("orrery.admin")],
    [
      "reads other runs",
      (host) =>
        (host.says = ({ permissions }) =>
          permissions.includes("files.read")
            ? {
                verdict: "accepted",
                workspaceId: host.workspaceId,
                grants: { permissions, runs: "own", workflows: "*" },
              }
            : undefined),
    ],
    [
      "is for another workspace",
      (host) =>
        (host.says = ({ permissions }) =>
          permissions.includes("files.read")
            ? {
                verdict: "accepted",
                workspaceId: "00000000-cf11-4f6d-9b36-77a4a7bf714f",
                grants: { permissions, runs: "all", workflows: "*" },
              }
            : undefined),
    ],
    [
      "is one the daemon refuses",
      (host) =>
        (host.says = ({ permissions }) => (permissions.includes("files.read") ? { verdict: "refused" } : undefined)),
    ],
  ])("never switches to one that %s", async (_what, change) => {
    const { app, host, context } = await signedInBefore();
    const lease = await app.open("lab");
    const before = lease.auth.read();
    change(host);
    const handOver = vi.fn(async () => true);
    await expect(app.renewForFiles("lab", context({ handOver }))).resolves.toBe("not-offered");
    expect(handOver).not.toHaveBeenCalled();
    expect(lease.auth.read()).toBe(before);
    expect(host.live()).toEqual([host.credentials[0]!.id]);
    await lease.release();
  });
});

describe("what the app remembers of it", () => {
  const target = { server: "lab", hostKeys: "keys" };
  const notesIn = (dir: string) => new WorkspaceFilesNotes(join(dir, "workspace-files.json"));
  const folder = () => {
    const dir = mkdtempSync(join(tmpdir(), "orrery-files-notes-"));
    dirs.push(dir);
    return dir;
  };

  it("is written beside a stray staging file, which it neither uses nor removes", () => {
    const dir = folder();
    for (const name of ["workspace-files.json.tmp", "workspace-files.json.0123.tmp"])
      writeFileSync(join(dir, name), "someone else's");
    const notes = notesIn(dir);
    notes.setCannot("lab", target, VERSION);
    expect(notesIn(dir).cannot("lab", target, VERSION)).toBe(true);
    expect(readdirSync(dir).sort()).toEqual([
      "workspace-files.json",
      "workspace-files.json.0123.tmp",
      "workspace-files.json.tmp",
    ]);
    if (process.platform !== "win32") expect(statSync(join(dir, "workspace-files.json")).mode & 0o777).toBe(0o600);
  });

  it("removes its own staging file when the write fails, and keeps what was there", () => {
    const dir = folder();
    const notes = notesIn(dir);
    notes.setCannot("lab", target, VERSION);
    stop({ step: "before writing workspace-files.json" });
    expect(() => notes.forget("lab")).toThrow();
    steps.at = () => undefined;
    expect(readdirSync(dir)).toEqual(["workspace-files.json"]);
    expect(notes.cannot("lab", target, VERSION)).toBe(true);
  });

  it("is nothing when the file cannot be read, and is written again", () => {
    const dir = folder();
    writeFileSync(join(dir, "workspace-files.json"), "{not json");
    const notes = notesIn(dir);
    expect(notes.cannot("lab", target, VERSION)).toBe(false);
    notes.setCannot("lab", target, VERSION);
    expect(notes.cannot("lab", target, VERSION)).toBe(true);
    expect(notes.cannot("lab", { ...target, hostKeys: "others" }, VERSION)).toBe(false);
    expect(notes.cannot("lab", target, "0.9.4")).toBe(false);
  });

  it("leaves the credential record as an earlier app reads it", async () => {
    const { app, context, record } = await signedInBefore();
    const lease = await app.open("lab");
    const fields = Object.keys(record().current!).sort();
    await app.renewForFiles("lab", context());
    expect(Object.keys(record()).sort()).toEqual(["current", "version"]);
    expect(Object.keys(record().current!).sort()).toEqual(fields);
    await lease.release();
  });
});

describe("replaces", () => {
  const held = { permissions: ["orrery.read", "orrery.write"], runs: "all", workflows: ["b", "a"] };
  it("takes a credential that reads files and is the same in everything else", () => {
    const next = { ...held, permissions: ["files.read", ...held.permissions], workflows: ["a", "b"] };
    expect(replaces(next, held)).toBe(true);
    expect(replaces(held, held)).toBe(false);
    expect(replaces({ ...next, permissions: ["files.read", "orrery.read"] }, held)).toBe(false);
    expect(replaces({ ...next, permissions: [...next.permissions, "orrery.admin"] }, held)).toBe(false);
    expect(replaces({ ...next, runs: "own" }, held)).toBe(false);
    expect(replaces({ ...next, workflows: "*" }, held)).toBe(false);
  });
});

describe("a long answer", () => {
  it("is given up when it does not end", async () => {
    let end: (exit: { kind: "exited"; code: number }) => void = () => undefined;
    const kill = vi.fn(() => end({ kind: "exited", code: 0 }));
    const execStreaming = () => ({ exit: new Promise((resolve) => (end = resolve)), kill });
    const tunnel = { execStreaming } as unknown as SshTunnel;
    await expect(runForList(tunnel, ["orrery"], 20)).rejects.toThrow();
    expect(kill).toHaveBeenCalledOnce();
  });
});
