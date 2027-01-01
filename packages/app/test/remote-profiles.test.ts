/**
 * SSH connection profiles (#874): the profile store, and profile connections through the
 * Workspace and ConnectionTarget transaction. Tunnels are fakes here; the protocol package's
 * remote-access tests run the real ssh against a real sshd.
 */
import { PROTOCOL_VERSION, type HelloResult } from "@orrery/protocol";
import {
  CredentialSlots,
  DEFAULT_SERVER_COMMAND,
  pinState,
  RENAMED_SERVER_COMMAND,
  tunnelKeyIdentity,
  TunnelRefusal,
  type TunnelRefusalCode,
  CredentialStorageUnavailable,
  ConnectionProfileSchema,
  type SecretCipher,
  type SshTunnel,
  type RemoteResult,
  type SshTunnelOptions,
  type TunnelState,
} from "@orrery/protocol/remote-access";
import { fakeRelease, windowsCourierHost } from "../../protocol/test/courier-fakes.js";
import { INSPECT_TIMEOUT_MS, SETUP_TIMEOUT_MS, WINDOWS_SETUP_TIMEOUT_MS } from "@orrery/protocol/server-setup";
import { connect as netConnect, type Socket } from "node:net";
import { WebSocketServer } from "ws";
import { z } from "zod";
import { streamTransport } from "../src/client/stream-transport.js";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import type { Readable } from "node:stream";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createServer } from "node:http";
import { DaemonClient } from "../src/client/daemon-client.js";
import { CredentialTransportUnavailable, type DaemonTokenSource } from "../src/client/auth.js";
import { DaemonSubscription } from "../src/client/subscription.js";
import { ConnectionRefusal, ConnectionTarget, connectionFailure } from "../src/main/connection-target.js";
import { installationId, principalFor, revokeCommand, type CredentialRecord } from "../src/main/remote-credentials.js";
import { parseArgs } from "node:util";
import { fileURLToPath } from "node:url";
import {
  helloVerdict,
  RemoteProfiles,
  type CredentialVerdict,
  type HelloAnswer,
  type ProfileLease,
  type RemoteProfilesDeps,
} from "../src/main/remote-profiles.js";
import { Workspace, type WorkspaceDeps } from "../src/main/workspace.js";
import { PreferencesFile } from "../src/preferences/preferences-file.js";

const TOKEN = "orrery_live_0123456789abcdefghij";
const cipher: SecretCipher = {
  isEncryptionAvailable: () => true,
  encryptString: (value) => Buffer.from(`sealed:${Buffer.from(value).toString("base64")}`),
  decryptString: (value) => Buffer.from(value.toString().replace(/^sealed:/, ""), "base64").toString(),
};

/**
 * Orrery's command line on the server, as `orrery auth issue|rotate|revoke --json` answers over
 * ssh. `fail` makes the next commands exit as a broken install would.
 */
class FakeServer {
  readonly commands: string[][] = [];
  readonly credentials = new Map<
    string,
    { token: string; principal: string; expiresAt: string; revoked: boolean; label?: string; preset?: string }
  >();

  /** Tokens the daemon accepts besides live issued ones (an imported credential). */
  readonly accepted = new Set<string>([TOKEN]);
  fail?: { code: number; lines: string[] } | undefined;
  /** The CLI names the server has, when not every name (a server installed before the rename). */
  clis?: string[] | undefined;
  /** The daemon answers from another workspace: it knows none of the issued credentials. */
  otherWorkspace = false;
  /** The daemon cannot be asked: every check comes back `unknown`. */
  silent = false;
  readonly workspaceId = "2c7bf988-cf11-4f6d-9b36-77a4a7bf714f";
  /** What the SSH user's shell start-up file prints before every command's own output. */
  shellNoise = "";
  /** The next commands run on the server, but the connection is lost before their answer arrives. */
  loseAnswers = 0;
  /** Holds every command until released, to look at what happens meanwhile. */
  gate?: Promise<void> | undefined;
  private next = 0;
  /** Standard input each command was given (the server setup's program, #881). */
  readonly inputs: string[] = [];
  /** What `python3 -` (the server setup, #881) prints and exits with. */
  setup: RemoteResult = {
    code: 0,
    stdout: [
      "Staging v0.8.0 (noise the app never reads)",
      'orrery-setup: {"detail": "", "result": "ok", "step": "platform"}',
      'orrery-setup: {"detail": "v0.8.0 staged from the signed bundle", "result": "changed", "step": "stage"}',
      'orrery-setup: {"detail": "could not enable lingering", "result": "warning", "step": "linger"}',
      'orrery-setup: {"account": "casey", "command": "/home/casey/.local/share/orrery-server/orrery", "done": true, "port": 6722, "root": "/home/casey/.local/share/orrery-server", "version": "0.8.0"}',
    ].join("\n"),
    serverLines: [],
  };
  /** What `python3 - --inspect` (the read-only check before a setup, #881) prints. */
  inspect: RemoteResult = {
    code: 0,
    stdout: [
      'orrery-setup: {"detail": "", "result": "ok", "step": "platform"}',
      'orrery-setup: {"account": "casey", "current": null, "inspected": true, "root": "/home/casey/.local/share/orrery-server"}',
    ].join("\n"),
    serverLines: [],
  };
  /** How often the setup asked which system this is (`serverOs`): a Linux one, unless `windows`. */
  probes = 0;
  /** A Windows server (#1238): answers `ver`, and runs its setup in PowerShell. */
  windows = false;
  /** What a bundle carried to a Windows server arrives in (#1812). */
  readonly courier = windowsCourierHost();
  /** How long each command's session was allowed, by its first word. */
  readonly timeouts: { word: string; timeoutMs: number | undefined }[] = [];
  run(command: readonly string[]): RemoteResult {
    if (command.join(" ") === "ver") {
      this.probes += 1;
      return this.windows
        ? { code: 0, stdout: "\r\nMicrosoft Windows [Version 10.0.26100.4349]\r\n", serverLines: [] }
        : { code: 127, stdout: "", serverLines: ["sh: 1: ver: not found"] };
    }
    this.commands.push([...command]);
    if (command[0] === "python3") return command.includes("--inspect") ? this.inspect : this.setup;
    // The Windows setup's options are the first line of its standard input.
    if (command[0] === "powershell")
      return this.inputs.at(-1)!.split("\n")[0]!.includes("Inspect=$true") ? this.inspect : this.setup;
    if (this.fail) return { code: this.fail.code, stdout: "", serverLines: this.fail.lines };
    if (this.clis && !this.clis.includes(command[0]!))
      return { code: 127, stdout: "", serverLines: [`bash: line 1: ${command[0]}: command not found`] };
    const words = [...command];
    const flag = (name: string) => {
      const at = words.indexOf(name);
      return at < 0 ? undefined : words[at + 1];
    };
    const [, , sub] = words;
    // The subject: after `--` when there is one (a revoke), else the word after the subcommand.
    const subject = words.includes("--") ? words[words.indexOf("--") + 1] : words[3];
    const gone = { code: 1, stdout: "", serverLines: [`error: no live credential ${subject}`] };
    if (sub === "issue" || sub === "rotate") {
      let principal = subject!;
      let label = flag("--label");
      if (sub === "rotate") {
        const old = this.credentials.get(subject!);
        if (!old || old.revoked) return gone;
        old.revoked = true;
        principal = old.principal;
        label = old.label;
      }
      const id = `cred${String(++this.next).padStart(8, "0")}`;
      const token = `orca1.${id}.secretsecretsecret${this.next}`;
      const expiresAt = flag("--expires-at")!;
      const preset = sub === "issue" ? flag("--preset") : undefined;
      this.credentials.set(id, {
        token,
        principal,
        expiresAt,
        revoked: false,
        ...(label ? { label } : {}),
        ...(preset ? { preset } : {}),
      });
      return {
        code: 0,
        stdout: JSON.stringify({ token, credential: { id, principal, label, expiresAt } }, null, 2),
        serverLines: [],
      };
    }
    if (sub === "list")
      return {
        code: 0,
        stdout: JSON.stringify(
          [...this.credentials].map(([id, c]) => ({
            id,
            principal: c.principal,
            label: c.label,
            expiresAt: c.expiresAt,
            ...(c.revoked ? { revokedAt: new Date().toISOString() } : {}),
          })),
          null,
          2,
        ),
        serverLines: [],
      };
    if (sub === "revoke") {
      const old = this.credentials.get(subject!);
      if (!old || old.revoked)
        return { code: 1, stdout: "", serverLines: ["error [CONFIG_INVALID]: no live credential has that id"] };
      old.revoked = true;
      return { code: 0, stdout: JSON.stringify({ id: subject, revoked: true }), serverLines: [] };
    }
    return { code: 1, stdout: "", serverLines: ["error [CONFIG_INVALID]: auth expects issue, list, rotate or revoke"] };
  }
  live(): string[] {
    return [...this.credentials].filter(([, c]) => !c.revoked).map(([id]) => id);
  }
  verdict(token: string): CredentialVerdict {
    if (this.silent) return "unknown";
    if (this.accepted.has(token)) return "accepted";
    const known = [...this.credentials.values()].find((c) => c.token === token);
    return known && !known.revoked && !this.otherWorkspace ? "accepted" : "refused";
  }
  /** The daemon does not say which workspace it serves. */
  anonymous = false;
  answer(token: string): HelloAnswer {
    const verdict = this.verdict(token);
    return verdict === "accepted" && !this.anonymous ? { verdict, workspaceId: this.workspaceId } : { verdict };
  }
}

class FakeTunnel {
  closed = 0;
  hostKeyFingerprint = "SHA256:fakeHostKey";
  readonly ran: (readonly string[])[] = [];
  execStreaming(
    command: readonly string[],
    onLine: (stream: "stdout" | "stderr", line: string) => void,
  ): { exit: Promise<{ kind: "exited"; code: number }>; kill(): void } {
    // The server's list of credentials, which may be long, is read this way.
    if (command[1] === "auth") {
      const exit = this.exec(command).then(({ code, stdout, serverLines }) => {
        for (const line of stdout.split("\n")) onLine("stdout", line);
        for (const line of serverLines) onLine("stderr", line);
        return { kind: "exited" as const, code };
      });
      return { exit, kill: () => undefined };
    }
    this.ran.push(command);
    return { exit: Promise.resolve({ kind: "exited", code: 0 }), kill: () => undefined };
  }
  refused = false;
  connects = 0;
  onStream?: (stream: Socket) => void;
  stateNow: TunnelState = { phase: "starting" };
  /** Like the real one: the keys of the pins it sealed once open (or for one command). */
  pinnedKeys: string | undefined;
  constructor(
    readonly options: SshTunnelOptions,
    private readonly outcome: Promise<string>,
    /** Where an authenticated stream ends up: the stand-in daemon's port. */
    private readonly daemonPort?: number,
    private readonly server = new FakeServer(),
  ) {}
  async exec(command: readonly string[], timeoutMs?: number, input?: string | Readable): Promise<RemoteResult> {
    await Promise.resolve();
    if (input !== undefined && typeof input !== "string") return this.server.courier.exec(command, timeoutMs, input);
    await this.server.gate;
    this.server.timeouts.push({ word: command[0]!, timeoutMs });
    if (input !== undefined) this.server.inputs.push(input);
    const result = this.server.run(command);
    if (this.server.loseAnswers > 0) {
      this.server.loseAnswers -= 1;
      throw new TunnelRefusal("timeout");
    }
    return this.server.shellNoise ? { ...result, stdout: this.server.shellNoise + result.stdout } : result;
  }
  async runOnce(command: readonly string[]): Promise<RemoteResult> {
    // Like the real one: an administrative connection never trusts a key on first use, and
    // carries nothing unless its pins vouch for the keys expected.
    if (pinState(this.options.knownHostsFile) !== "pinned") throw new TunnelRefusal("host-key-missing");
    this.seal();
    try {
      return await this.exec(command);
    } finally {
      await this.close();
    }
  }
  connect(): Socket {
    if (this.stateNow.phase !== "open" || !this.daemonPort) throw new TunnelRefusal("closed");
    this.connects += 1;
    const stream = netConnect(this.daemonPort, "127.0.0.1");
    this.onStream?.(stream);
    return stream;
  }
  get state(): TunnelState {
    return this.stateNow;
  }
  open(): Promise<string> {
    return this.outcome.then(
      (url) => {
        // ssh's accept-new on first use: the probe pins the server's key.
        const pins = this.options.knownHostsFile;
        if (pinState(pins) === "none") {
          if (this.options.pinnedOnly) throw new TunnelRefusal("host-key-missing");
          mkdirSync(dirname(pins), { recursive: true });
          writeFileSync(pins, "orrery-lab ssh-ed25519 AAAAFIRSTUSE\n");
        }
        this.seal();
        this.stateNow = { phase: "open", localPort: Number(new URL(url).port) };
        return url;
      },
      (error: unknown) => {
        this.stateNow = { phase: "failed", refusal: "auth-failed" };
        throw error;
      },
    );
  }
  remoteRefused(): boolean {
    return this.refused;
  }
  private seal(): void {
    const keys = tunnelKeyIdentity(this.options.knownHostsFile, this.options.profile.jump !== undefined);
    if (this.options.expectKeys !== undefined && keys !== this.options.expectKeys)
      throw new TunnelRefusal("host-key-changed");
    this.pinnedKeys = keys;
  }
  async close(): Promise<void> {
    this.closed += 1;
    this.stateNow = { phase: "closed" };
  }
}

function store(
  outcome: () => Promise<string> = () => Promise.resolve("http://127.0.0.1:41000"),
  daemonPort?: number,
  extra: Partial<RemoteProfilesDeps> = {},
) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-profiles-"));
  const tunnels: FakeTunnel[] = [];
  const server = new FakeServer();
  const profiles = new RemoteProfiles({
    dir,
    cipher,
    hostname: "Casey's PC",
    tunnel: (options) => {
      const tunnel = new FakeTunnel(options, outcome(), daemonPort, server);
      tunnels.push(tunnel);
      return tunnel as unknown as SshTunnel;
    },
    // The daemon's verdict on a credential, without a request of its own on the streams.
    verify: async (_connect, _url, token) => server.answer(token),
    ...extra,
  });
  return { dir, profiles, tunnels, server };
}

describe("RemoteProfiles", () => {
  it("saves nonsecret profiles, seals credentials, and never returns them", async () => {
    const { dir, profiles } = store();
    const view = profiles.save({ name: "Build box", destination: "casey@build", sshPort: 2222 });
    expect(view).toMatchObject({ id: "build-box", remotePort: 6722, hasCredential: false, hostKeyPinned: false });
    expect(() => profiles.save({ name: "x", destination: "casey@build", token: TOKEN })).toThrow();
    const imported = await profiles.importCredential("build-box", `${TOKEN}\n`);
    expect(imported.hasCredential).toBe(true);
    expect(JSON.stringify(profiles.list())).not.toContain(TOKEN);
    expect(readFileSync(join(dir, "profiles.json"), "utf8")).not.toContain(TOKEN);
    const vault = join(dir, "credentials", "vault");
    expect(readdirSync(vault)).toHaveLength(1);
    expect(readFileSync(join(vault, readdirSync(vault)[0]!), "utf8")).not.toContain(TOKEN);
    await expect(profiles.importCredential("build-box", "not a token")).rejects.toThrow(
      "not an Orrery daemon credential",
    );
  });

  it("removing a profile removes its keychain entry and pinned key", async () => {
    const { dir, profiles } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await profiles.importCredential("lab", TOKEN);
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), "lab ssh-ed25519 AAAA\n");
    expect(profiles.list()[0]?.hostKeyPinned).toBe(true);
    // Imported by hand: Orrery never issued it, so there is nothing for it to revoke.
    await expect(profiles.remove("lab")).resolves.toBe("none");
    expect(profiles.list()).toEqual([]);
    expect(existsSync(join(dir, "credentials", "lab.credential"))).toBe(false);
    expect(existsSync(join(dir, "known_hosts", "lab"))).toBe(false);
  });

  it("pointing a profile at another server forgets its key and credential", async () => {
    const { dir, profiles } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await profiles.importCredential("lab", TOKEN);
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), "lab ssh-ed25519 AAAA\n");
    expect(profiles.save({ id: "lab", name: "Lab 2", destination: "lab" })).toMatchObject({
      hasCredential: true,
      hostKeyPinned: true,
    });
    expect(profiles.save({ id: "lab", name: "Lab 2", destination: "other" })).toMatchObject({
      hasCredential: false,
      hostKeyPinned: false,
    });
  });

  it("keeps an approved server updater per profile until it points elsewhere, its key is reset or it is removed (#879)", async () => {
    const { dir, profiles } = store();
    const updater = {
      adapter: "/opt/orrery/orrery-release.py",
      manifest: "/etc/orrery/deployment.json",
      hostKey: "SHA256:abc",
      workspaceId: "9b2b3c5e-3c0e-4f6a-9a59-6c1b8e6f0a11",
    };
    expect(() => profiles.approveServerUpdater("lab", updater)).toThrow("no longer exists");
    profiles.save({ name: "Lab", destination: "lab" });
    expect(profiles.serverUpdater("lab")).toBeUndefined();
    expect(() => profiles.approveServerUpdater("lab", { ...updater, adapter: "relative.py" })).toThrow();
    expect(() => profiles.approveServerUpdater("lab", { ...updater, hostKey: "abc" })).toThrow();
    profiles.approveServerUpdater("lab", updater);
    expect(profiles.serverUpdater("lab")).toEqual(updater);
    // Not part of the profile the renderer sees or edits.
    expect(JSON.stringify(profiles.list())).not.toContain("orrery-release");
    profiles.save({ id: "lab", name: "Lab 2", destination: "lab" });
    expect(profiles.serverUpdater("lab")).toEqual(updater);
    profiles.forgetHostKey("lab");
    expect(profiles.serverUpdater("lab")).toBeUndefined();
    profiles.approveServerUpdater("lab", updater);
    profiles.save({ id: "lab", name: "Lab 2", destination: "other" });
    expect(profiles.serverUpdater("lab")).toBeUndefined();
    profiles.approveServerUpdater("lab", updater);
    await profiles.remove("lab");
    profiles.save({ name: "Lab", destination: "lab" });
    expect(profiles.serverUpdater("lab")).toBeUndefined();
    // An unreadable approvals file approves nothing.
    writeFileSync(join(dir, "server-updaters.json"), "{not json");
    expect(profiles.serverUpdater("lab")).toBeUndefined();
  });

  it("keeps a lease's sealed pins across host-key observations, and a pin replacement changes them", async () => {
    const { dir, profiles, tunnels } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await profiles.importCredential("lab", TOKEN);
    const a = await profiles.open("lab");
    const sealed = a.pinnedKeys();
    expect(sealed).toBe(tunnels[0]!.pinnedKeys);
    expect(sealed).toBeDefined();
    // Another stream's ssh output updates the last-observed key; the sealed pins do not move.
    tunnels[0]!.hostKeyFingerprint = "SHA256:observedOnAnotherStream";
    expect(a.hostKey()).toBe("SHA256:observedOnAnotherStream");
    expect(a.pinnedKeys()).toBe(sealed);
    // A tunnel resealed under other pins no longer vouches for this lease.
    tunnels[0]!.pinnedKeys = "resealed";
    expect(a.pinnedKeys()).toBeUndefined();
    tunnels[0]!.pinnedKeys = sealed;
    await a.release();
    expect(a.pinnedKeys()).toBeUndefined();

    // A real pin replacement: forget the key and pin the one the server presents now.
    profiles.forgetHostKey("lab");
    writeFileSync(join(dir, "known_hosts", "lab"), "orrery-lab ssh-ed25519 AAAAREPLACEDKEY\n");
    await profiles.importCredential("lab", TOKEN);
    const b = await profiles.open("lab");
    expect(b.pinnedKeys()).toBeDefined();
    expect(b.pinnedKeys()).not.toBe(sealed);
    await b.release();
  });

  it("shares one tunnel per profile, closes it with its last user, and refuses edits while in use", async () => {
    const { profiles, tunnels } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await profiles.importCredential("lab", TOKEN);
    const a = await profiles.open("lab");
    const b = await profiles.open("lab");
    expect(tunnels).toHaveLength(1);
    expect(tunnels[0]!.options.knownHostsFile).toMatch(/known_hosts[\\/]lab$/);
    expect(a.url).toBe("http://127.0.0.1:41000");
    expect(a.auth.read()).toBe(TOKEN);
    expect(a.hostKey()).toBe("SHA256:fakeHostKey");
    a.exec(["true"], () => {});
    expect(tunnels[0]!.ran).toEqual([["true"]]);
    await expect(profiles.remove("lab")).rejects.toThrow("Connect to another daemon");
    expect(() => profiles.save({ id: "lab", name: "Lab", destination: "x" })).toThrow("Connect to another daemon");
    // An import is refused before a file is picked, with the reason the person sees (#1741).
    expect(() => profiles.checkImportable(profiles.ticket("lab"))).toThrow(
      "Connect to another daemon before importing a credential for this profile.",
    );
    await a.release();
    await a.release();
    // A released lease runs nothing, even while the shared tunnel stays open for `b`.
    expect(() => a.exec(["true"], () => {})).toThrow(expect.objectContaining({ code: "closed" }));
    expect(tunnels[0]!.closed).toBe(0);
    await b.release();
    expect(tunnels[0]!.closed).toBe(1);
    await profiles.remove("lab");
  });

  it("a failed tunnel is released and the next open starts a new one", async () => {
    let fail = true;
    const { profiles, tunnels } = store(() =>
      fail ? Promise.reject(new Error("refused")) : Promise.resolve("http://127.0.0.1:41001"),
    );
    profiles.save({ name: "Lab", destination: "lab" });
    await profiles.importCredential("lab", TOKEN);
    await expect(profiles.open("lab")).rejects.toThrow("refused");
    expect(tunnels[0]!.closed).toBe(1);
    fail = false;
    await expect(profiles.open("lab")).resolves.toMatchObject({ url: "http://127.0.0.1:41001" });
    expect(tunnels).toHaveLength(2);
    await profiles.close();
  });
});

describe("pending work does not outlive a profile change", () => {
  it("writes a picked credential only into the profile the picker was opened for", async () => {
    const { profiles } = store();
    profiles.save({ name: "Lab", destination: "lab" });

    // Unchanged while the picker was open: stored. An idle profile passes the check made before the picker.
    expect(() => profiles.checkImportable(profiles.ticket("lab"))).not.toThrow();
    expect((await profiles.importCredential("lab", TOKEN, profiles.ticket("lab"))).hasCredential).toBe(true);

    for (const change of [
      () => profiles.save({ id: "lab", name: "Lab", destination: "other" }),
      () => profiles.save({ id: "lab", name: "Renamed", destination: "lab" }),
      () => profiles.forgetHostKey("lab"),
    ]) {
      profiles.save({ id: "lab", name: "Lab", destination: "lab" });
      const ticket = profiles.ticket("lab");
      change();
      await expect(profiles.importCredential("lab", TOKEN, ticket)).rejects.toThrow("profile changed");
    }

    // Removed, then recreated under the same id: still not the profile the picker was for.
    const ticket = profiles.ticket("lab");
    await profiles.remove("lab");
    await expect(profiles.importCredential("lab", TOKEN, ticket)).rejects.toThrow("no longer exists");
    profiles.save({ name: "Lab", destination: "lab" });
    await expect(profiles.importCredential("lab", TOKEN, ticket)).rejects.toThrow("profile changed");
    expect(profiles.list()[0]?.hasCredential).toBe(false);
  });

  it("raises the revision a watcher keys on for every change, a credential import included (#882)", async () => {
    const { profiles } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const seen = [profiles.revisionOf("lab")];
    for (const change of [
      async () => profiles.importCredential("lab", TOKEN),
      () => profiles.save({ id: "lab", name: "Lab", destination: "lab" }),
      () => profiles.forgetHostKey("lab"),
      async () => profiles.importCredential("lab", TOKEN),
      () => profiles.useAutomaticSignIn("lab"),
    ]) {
      await Promise.resolve(change());
      seen.push(profiles.revisionOf("lab"));
    }
    for (let i = 1; i < seen.length; i++) expect(seen[i]).toBeGreaterThan(seen[i - 1]!);
  });

  it("refuses a pin reset while a connect is in flight or open, and allows it after a failure", async () => {
    let finish!: (url: string) => void;
    const { profiles, tunnels } = store(() => new Promise<string>((resolve) => (finish = resolve)));
    profiles.save({ name: "Lab", destination: "lab" });
    await profiles.importCredential("lab", TOKEN);
    const pending = profiles.open("lab");
    await vi.waitFor(() => expect(tunnels).toHaveLength(1));
    expect(() => profiles.forgetHostKey("lab")).toThrow("Connect to another daemon");
    finish("http://127.0.0.1:41000");
    const lease = await pending;
    expect(() => profiles.forgetHostKey("lab")).toThrow("Connect to another daemon");
    tunnels[0]!.stateNow = { phase: "failed", refusal: "host-key-changed" };
    profiles.forgetHostKey("lab");
    // The lease that predates the reset never yields the credential again.
    tunnels[0]!.stateNow = { phase: "open", localPort: 41000 };
    expect(() => lease.auth.read()).toThrow(CredentialTransportUnavailable);
    await lease.release();
  });

  it("shows an enrolled pin that went missing, and forgetting it is the only reset", () => {
    const { dir, profiles } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), "orrery-lab ssh-ed25519 AAAA\n");
    writeFileSync(join(dir, "known_hosts", "lab.enrolled"), "enrolled\n");
    expect(profiles.list()[0]).toMatchObject({ hostKeyPinned: true });
    expect(profiles.list()[0]).not.toHaveProperty("hostKeyMissing");
    writeFileSync(join(dir, "known_hosts", "lab"), "");
    expect(profiles.list()[0]).toMatchObject({ hostKeyPinned: false, hostKeyMissing: true });
    profiles.forgetHostKey("lab");
    expect(profiles.list()[0]).toMatchObject({ hostKeyPinned: false });
    expect(profiles.list()[0]).not.toHaveProperty("hostKeyMissing");
    expect(existsSync(join(dir, "known_hosts", "lab.enrolled"))).toBe(false);
  });
});

const hello = {
  protocol: PROTOCOL_VERSION,
  orreryVersion: "test",
  capabilities: ["runs.read", "runs.subscribe"] as HelloResult["capabilities"],
  identity: { workspaceId: "2c7bf988-cf11-4f6d-9b36-77a4a7bf714f", instanceId: "44112345-b16c-44ba-831d-a66f44488f66" },
};
const reply = (result: unknown) => new Response(JSON.stringify({ kind: "response", id: 1, ok: true, result }));

describe("credentials travel only on the tunnel's authenticated streams", () => {
  /** A stand-in daemon: what the far end of an authenticated ssh stream reaches. */
  async function daemonRig(
    stall = false,
    accept: (authorization: string | undefined) => boolean = () => true,
    /** Who the daemon authenticated: answers `operator.discover` for that principal. */
    principalOf: (authorization: string | undefined) => string | undefined = () => undefined,
  ) {
    const rpc: (string | undefined)[] = [];
    const sockets: (string | undefined)[] = [];
    const server = createServer((request, response) => {
      rpc.push(request.headers.authorization);
      const body: Buffer[] = [];
      request.on("data", (chunk: Buffer) => body.push(chunk));
      request.on("end", () => {
        if (stall) return;
        if (!accept(request.headers.authorization)) {
          response.writeHead(401);
          response.end(
            JSON.stringify({ kind: "response", id: 1, ok: false, error: { code: "AUTH_INVALID", message: "no" } }),
          );
          return;
        }
        let method: string | undefined;
        try {
          method = (JSON.parse(Buffer.concat(body).toString()) as { method?: string }).method;
        } catch {
          method = undefined;
        }
        const principal = principalOf(request.headers.authorization);
        if (method === "operator.discover" && principal) {
          response.end(
            JSON.stringify({
              kind: "response",
              id: 1,
              ok: true,
              result: {
                target: hello.identity,
                protocol: PROTOCOL_VERSION,
                orreryVersion: "test",
                principalId: principal,
                authentication: "credential",
                scope: { runs: "owned", workflows: "*", permissions: [] },
                operations: [],
                collections: [],
                asOf: new Date().toISOString(),
              },
            }),
          );
          return;
        }
        const methods = principal ? ["hello", "operator.discover"] : ["hello"];
        response.end(JSON.stringify({ kind: "response", id: 1, ok: true, result: { ...hello, methods } }));
      });
    });
    const wss = new WebSocketServer({ server, handleProtocols: () => "orrery.v1" });
    wss.on("connection", (socket, request) => {
      sockets.push(request.headers["sec-websocket-protocol"]);
      socket.on("error", () => {});
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const address = server.address();
    const port = typeof address === "object" && address ? address.port : 0;
    // An impostor where the tunnel's URL points: it must never hear from the client.
    const offered: (string | undefined)[] = [];
    const impostor = createServer((request, response) => {
      offered.push(request.headers.authorization ?? request.headers["sec-websocket-protocol"]?.toString());
      response.end("{}");
    });
    impostor.on("upgrade", (request, socket) => {
      offered.push(request.headers["sec-websocket-protocol"]);
      socket.destroy();
    });
    await new Promise<void>((resolve) => impostor.listen(0, "127.0.0.1", resolve));
    const impostorAddress = impostor.address();
    const url = `http://127.0.0.1:${typeof impostorAddress === "object" && impostorAddress ? impostorAddress.port : 0}`;
    const close = async () => {
      for (const client of wss.clients) client.terminate();
      server.closeAllConnections();
      impostor.closeAllConnections();
      await new Promise((resolve) => wss.close(resolve));
      await new Promise((resolve) => server.close(resolve));
      await new Promise((resolve) => impostor.close(resolve));
    };
    return { port, rpc, sockets, offered, url, close };
  }

  it("checks a credential with the daemon over the tunnel's own streams (#875)", async () => {
    let known: string | undefined;
    let issuedTo: (token: string) => string | undefined = () => undefined;
    const daemon = await daemonRig(
      false,
      (authorization) => authorization === `Bearer ${known}`,
      (authorization) => (authorization === `Bearer ${known}` && known ? issuedTo(known) : undefined),
    );
    try {
      // The daemon's own check (hello, then credential-authenticated discovery), not the seam.
      const { profiles, server } = store(() => Promise.resolve(daemon.url), daemon.port, { verify: helloVerdict });
      issuedTo = (token) => [...server.credentials.values()].find((c) => c.token === token)?.principal;
      profiles.save({ name: "Lab", destination: "lab" });
      // The daemon knows none of what the server's CLI issues: another workspace.
      await expect(profiles.open("lab")).rejects.toMatchObject({ code: "wrong-workspace" });
      expect(daemon.rpc).toHaveLength(1);
      expect(daemon.rpc[0]).toMatch(/^Bearer orca1\.cred/);
      expect(server.live()).toEqual([]);
      // It knows the next one: accepted, and the sign-in check went only to the daemon.
      known = "orca1.cred00000002.secretsecretsecret2";
      const lease = await profiles.open("lab");
      expect(lease.auth.read()).toBe(known);
      expect(daemon.rpc.at(-1)).toBe(`Bearer ${known}`);
      expect(daemon.offered).toEqual([]);
      await lease.release();
    } finally {
      await daemon.close();
    }
  });

  it("never confirms a credential on a daemon that ignores it (open loopback), and takes it back (#875 review 4)", async () => {
    // Answers hello, naming its workspace, whatever the token: no credential-authenticated discovery.
    const daemon = await daemonRig();
    try {
      const { profiles, server } = store(() => Promise.resolve(daemon.url), daemon.port, { verify: helloVerdict });
      profiles.save({ name: "Lab", destination: "lab" });
      await expect(profiles.open("lab")).rejects.toMatchObject({ code: "unverified" });
      expect(daemon.rpc.length).toBeGreaterThan(0);
      expect(server.live()).toEqual([]);
      expect(profiles.list()[0]!.hasCredential).toBe(false);
    } finally {
      await daemon.close();
    }
  });

  it("never switches to a credential no daemon has confirmed, and the probe still says why", async () => {
    const { profiles, server } = store(undefined, undefined, { verify: helloVerdict });
    profiles.save({ name: "Lab", destination: "lab" });
    const lease = await profiles.open("lab");
    // Issued and staged, not used: nothing answered to accept it.
    expect(lease.auth.read()).toBeUndefined();
    expect(profiles.list()[0]!.hasCredential).toBe(false);
    await lease.release();
    // The next connect asks about the staged one again rather than issuing another.
    await (await profiles.open("lab")).release();
    expect(server.commands.map((c) => c[2])).toEqual(["issue"]);
  });

  it("sends RPCs and the socket's credential over connect() streams, never to the URL", async () => {
    const daemon = await daemonRig();
    try {
      const { profiles, tunnels } = store(() => Promise.resolve(daemon.url), daemon.port);
      profiles.save({ name: "Lab", destination: "lab" });
      await profiles.importCredential("lab", TOKEN);
      const lease = await profiles.open("lab");
      const client = new DaemonClient(lease.url, lease.transport.fetch, {
        auth: lease.auth,
        requireAuthentication: true,
        socket: lease.transport.socket,
      });
      expect((await client.hello("probe")).orreryVersion).toBe("test");
      expect(daemon.rpc).toEqual([`Bearer ${TOKEN}`]);

      const opened = vi.fn();
      const handle = lease.transport.socket(
        client.socketUrl,
        { onOpen: opened, onMessage: () => {}, onClose: () => {} },
        ["orrery.v1", `orrery.bearer.${TOKEN}`],
      );
      await vi.waitFor(() => expect(opened).toHaveBeenCalled());
      expect(daemon.sockets.map((header) => header?.split(/,\s*/))).toEqual([["orrery.v1", `orrery.bearer.${TOKEN}`]]);
      handle.close();

      expect(tunnels[0]!.connects).toBeGreaterThanOrEqual(2);
      expect(daemon.offered).toEqual([]);
      await lease.release();
    } finally {
      await daemon.close();
    }
  });

  it("fails a request whose stream is lost mid-flight, without redialling or reissuing it", async () => {
    const daemon = await daemonRig(true);
    try {
      const { profiles, tunnels } = store(() => Promise.resolve(daemon.url), daemon.port);
      profiles.save({ name: "Lab", destination: "lab" });
      await profiles.importCredential("lab", TOKEN);
      const lease = await profiles.open("lab");
      const streams: Socket[] = [];
      tunnels[0]!.onStream = (stream) => streams.push(stream);
      const client = new DaemonClient(lease.url, lease.transport.fetch, {
        auth: lease.auth,
        requireAuthentication: true,
      });
      const call = client.call("runs.list", {}, z.unknown());
      // ssh dies once the request is on the wire, before any answer: the connection ends with it.
      await vi.waitFor(() => expect(daemon.rpc).toHaveLength(1));
      streams[0]!.destroy();
      await expect(call).rejects.toThrow();
      expect(tunnels[0]!.connects).toBe(1);
      expect(daemon.offered).toEqual([]);
      await lease.release();
    } finally {
      await daemon.close();
    }
  });

  it("refuses every connection after release, a profile change, or a tunnel failure, and reads stop", async () => {
    const daemon = await daemonRig();
    try {
      const { profiles, tunnels } = store(() => Promise.resolve(daemon.url), daemon.port);
      profiles.save({ name: "Lab", destination: "lab" });
      await profiles.importCredential("lab", TOKEN);

      // Released: the transport has nothing to connect through.
      const first = await profiles.open("lab");
      const client = new DaemonClient(first.url, first.transport.fetch, { auth: first.auth });
      await first.release();
      expect(() => first.auth.read()).toThrow(CredentialTransportUnavailable);
      await expect(first.transport.fetch(`${first.url}/rpc`, { method: "POST", body: "{}" })).rejects.toBeInstanceOf(
        CredentialTransportUnavailable,
      );
      await expect(client.hello("after-release")).rejects.toBeInstanceOf(CredentialTransportUnavailable);
      const closes = vi.fn();
      first.transport.socket(client.socketUrl, { onOpen: () => {}, onMessage: () => {}, onClose: closes }, [
        "orrery.v1",
      ]);
      await vi.waitFor(() => expect(closes).toHaveBeenCalled());
      expect(tunnels[0]!.connects).toBe(0);

      // Failed for good (say the host key changed): no reads, no connections.
      const second = await profiles.open("lab");
      tunnels[1]!.stateNow = { phase: "failed", refusal: "host-key-changed" };
      expect(() => second.auth.read()).toThrow(CredentialTransportUnavailable);
      await expect(second.transport.fetch(`${second.url}/rpc`, { method: "POST", body: "{}" })).rejects.toThrow();
      expect(tunnels[1]!.connects).toBe(0);

      // The pin reset that failure allows also ends the lease that predates it.
      profiles.forgetHostKey("lab");
      tunnels[1]!.stateNow = { phase: "open", localPort: 41000 };
      await expect(second.transport.fetch(`${second.url}/rpc`, { method: "POST", body: "{}" })).rejects.toBeInstanceOf(
        CredentialTransportUnavailable,
      );
      expect(tunnels[1]!.connects).toBe(0);
      await second.release();
      expect(daemon.rpc).toEqual([]);
      expect(daemon.offered).toEqual([]);
    } finally {
      await daemon.close();
    }
  });
});

/** What a fake lease's tunnel reports: the last-observed host key and the pins it sealed. */
interface LeaseKeys {
  observed?: string;
  pins?: string;
}

function lease(id: string, url: string, released: string[], refused = false, keys: LeaseKeys = {}): ProfileLease {
  const auth: DaemonTokenSource = { read: () => TOKEN, refresh: () => true };
  return {
    profile: { id, name: id.toUpperCase(), destination: `casey@${id}`, remotePort: 6722 },
    url,
    auth,
    remoteRefused: () => refused,
    exec: () => {
      throw new Error("workspace tests run nothing on the server");
    },
    hostKey: () => keys.observed,
    pinnedKeys: () => keys.pins,
    transport: streamTransport(() => {
      throw new Error("workspace tests use their own fetch");
    }),
    release: vi.fn(async () => {
      released.push(id);
    }),
  };
}

function workspaceRig(
  options: { savedProfile?: string; fetcher?: typeof fetch; refused?: boolean; keys?: LeaseKeys } = {},
) {
  const released: string[] = [];
  const opened: string[] = [];
  const auths: (DaemonTokenSource | undefined)[] = [];
  const stop = vi.fn(async () => {});
  const deps: WorkspaceDeps = {
    savedProfile: options.savedProfile,
    openProfile: async (id) => {
      if (id === "missing") throw new ConnectionRefusal("That profile no longer exists.");
      opened.push(id);
      return lease(id, `http://127.0.0.1:${41000 + opened.length}`, released, options.refused, options.keys);
    },
    defaultPath: () => "/workspace",
    defaultUrl: "http://localhost:6722",
    findEntry: () => "daemon.mjs",
    start: async () => ({ url: "http://localhost:8888", pid: 1, stop }),
    client: (url, clientOptions) => {
      auths.push(clientOptions.auth);
      return new DaemonClient(url, options.fetcher ?? (async () => reply(hello)));
    },
    subscribe: () =>
      new DaemonSubscription({
        url: "ws://localhost",
        params: {},
        onNotification: () => {},
        socket: () => ({ send: () => {}, close: () => {} }),
      }),
    onSwitch: vi.fn(),
    onSnapshot: vi.fn(),
    onDaemonGone: vi.fn(),
    onTarget: vi.fn(),
  };
  return { workspace: new Workspace(deps), deps, released, opened, auths, stop };
}

describe("profile connections", () => {
  afterEach(() => vi.restoreAllMocks());

  it("starts a saved profile's tunnel at launch, without a bundled daemon", async () => {
    const r = workspaceRig({ savedProfile: "lab" });
    await r.workspace.connect();
    expect(r.opened).toEqual(["lab"]);
    expect(r.stop).not.toHaveBeenCalled();
    expect(r.workspace.connectionTarget).toMatchObject({
      source: "saved",
      url: "http://127.0.0.1:41001",
      profile: { id: "lab", name: "LAB", destination: "casey@lab" },
    });
    expect(r.auths.at(-1)?.read()).toBe(TOKEN);
    await r.workspace.close();
    expect(r.released).toEqual(["lab"]);
  });

  it("names a profile connection's recovery endpoint by its sealed pins, not the last-observed key (#357)", async () => {
    const keys: LeaseKeys = { observed: "SHA256:first", pins: "pins-v1" };
    const r = workspaceRig({ savedProfile: "lab", keys });
    await r.workspace.connect();
    const endpoint = r.workspace.profileEndpoint;
    expect(endpoint).toMatchObject({ id: "lab", remotePort: 6722, pins: "pins-v1" });
    // Another stream observing a key changes nothing the journal looks up by.
    keys.observed = "SHA256:observedLater";
    expect(r.workspace.profileEndpoint).toEqual(endpoint);
    // A real pin replacement does, and a lease whose pins no longer hold has no endpoint.
    keys.pins = "pins-v2";
    expect(r.workspace.profileEndpoint).toEqual({ ...endpoint, pins: "pins-v2" });
    delete keys.pins;
    expect(r.workspace.profileEndpoint).toBeUndefined();
    await r.workspace.close();
  });

  it("a saved profile that cannot connect leaves the app disconnected with the reason, not on another daemon", async () => {
    const r = workspaceRig({ savedProfile: "missing" });
    await r.workspace.connect();
    expect(r.deps.onDaemonGone).toHaveBeenCalledWith(expect.stringContaining("no longer exists"));
    expect(r.workspace.connectionTarget).toMatchObject({ source: "saved", url: "" });
    expect(r.stop).not.toHaveBeenCalled();
    await r.workspace.close();
  });

  describe("a saved profile the app cannot reach at start (#2679)", () => {
    const view = { name: "LAB", destination: "casey@lab", hostKeyPinned: true };
    /** `answers`: what each open gives, a refusal or the lease; the last one repeats. */
    function unreachedRig(answers: (TunnelRefusalCode | "up")[], extra: Partial<WorkspaceDeps> = {}) {
      const r = workspaceRig({ savedProfile: "lab" });
      const open = r.deps.openProfile!;
      const tries = vi.fn();
      r.deps.openProfile = async (id) => {
        const answer = answers.length > 1 ? answers.shift()! : answers[0]!;
        tries(answer);
        if (answer !== "up") throw new TunnelRefusal(answer);
        return open(id);
      };
      Object.assign(r.deps, { savedProfileView: () => view, profileRetryMs: [1], ...extra });
      return { ...r, tries };
    }

    it("names the machine and the problem, keeps trying, and connects when it answers", async () => {
      const r = unreachedRig(["timeout", "unreachable", "up"]);
      await r.workspace.connect();
      const first = r.workspace.connectionTarget;
      expect(first).toMatchObject({
        source: "saved",
        url: "",
        unreached: { id: "lab", name: "LAB", destination: "casey@lab", retrying: true },
      });
      expect(first.unreached?.reason).toMatch(/did not finish opening in time/);
      await vi.waitFor(() => expect(r.workspace.connectionTarget.profile?.id).toBe("lab"));
      expect(r.workspace.connectionTarget.unreached).toBeUndefined();
      // The same target, reached: what a person typed meanwhile still belongs to it.
      expect(r.workspace.connectionTarget.epoch).toBe(first.epoch);
      expect(r.workspace.subscription).toBeDefined();
      expect(r.deps.onSwitch).toHaveBeenLastCalledWith(false);
      const reasons = vi.mocked(r.deps.onTarget!).mock.calls.map(([target]) => target.unreached?.reason);
      expect(reasons).toContainEqual(expect.stringMatching(/could not be reached/));
      await r.workspace.close();
      expect(r.released).toEqual(["lab"]);
    });

    it.each(["host-key-changed", "auth-failed", "approval-timeout"] as const)(
      "leaves %s to the person, at start and after a try",
      async (refusal) => {
        const atStart = unreachedRig([refusal]);
        await atStart.workspace.connect();
        const later = unreachedRig(["unreachable", refusal]);
        await later.workspace.connect();
        await vi.waitFor(() => expect(later.workspace.connectionTarget.unreached?.retrying).toBeUndefined());
        await new Promise((resolve) => setTimeout(resolve, 20));
        expect(atStart.tries).toHaveBeenCalledTimes(1);
        expect(later.tries).toHaveBeenCalledTimes(2);
        expect(atStart.workspace.connectionTarget.unreached?.reason).toBe(
          later.workspace.connectionTarget.unreached?.reason,
        );
        await atStart.workspace.close();
        await later.workspace.close();
      },
    );

    it("never trusts a key on first use by itself", async () => {
      const r = unreachedRig(["unreachable", "up"], { savedProfileView: () => ({ ...view, hostKeyPinned: false }) });
      await r.workspace.connect();
      await vi.waitFor(() => expect(r.workspace.connectionTarget.unreached?.retrying).toBeUndefined());
      expect(r.tries).toHaveBeenCalledTimes(1);
      await r.workspace.close();
    });

    it("lets go of a tunnel that opened after the person connected elsewhere", async () => {
      const r = unreachedRig(["unreachable"]);
      let opened!: (value: ProfileLease) => void;
      await r.workspace.connect();
      r.deps.openProfile = () => new Promise<ProfileLease>((resolve) => (opened = resolve));
      await vi.waitFor(() => expect(opened).toBeDefined());
      await new ConnectionTarget({
        prepare: (request, source) => r.workspace.prepareConnection(request, source),
        save: () => {},
        guard: async () => true,
        release: () => {},
      }).connect("http://localhost:7000");
      const released: string[] = [];
      opened(lease("lab", "http://127.0.0.1:41009", released));
      await vi.waitFor(() => expect(released).toEqual(["lab"]));
      expect(r.workspace.connectionTarget).toMatchObject({ url: "http://localhost:7000", source: "saved" });
      expect(r.workspace.connectionTarget.unreached).toBeUndefined();
      await r.workspace.close();
    });

    it("stops a try while the profile is changed, then goes on with what it says then", async () => {
      const r = unreachedRig(["unreachable"]);
      await r.workspace.connect();
      let refuse!: (error: Error) => void;
      r.deps.openProfile = () => new Promise<ProfileLease>((_resolve, reject) => (refuse = reject));
      r.deps.abandonProfile = vi.fn(async () => refuse(new TunnelRefusal("closed")));
      await vi.waitFor(() => expect(refuse).toBeDefined());
      const change = vi.fn(() => {
        r.deps.savedProfileView = () => ({ ...view, destination: "casey@lab-2" });
        r.deps.openProfile = async (id) => lease(id, "http://127.0.0.1:41009", r.released);
        return "saved";
      });
      await expect(r.workspace.whileProfileIdle("lab", change)).resolves.toBe("saved");
      expect(r.deps.abandonProfile).toHaveBeenCalledOnce();
      expect(r.workspace.connectionTarget.unreached).toMatchObject({ destination: "casey@lab-2", retrying: true });
      await vi.waitFor(() => expect(r.workspace.connectionTarget.profile?.id).toBe("lab"));
      await r.workspace.close();
    });

    it("stops being set to a profile that is removed", async () => {
      const r = unreachedRig(["unreachable"]);
      await r.workspace.connect();
      await r.workspace.whileProfileIdle("lab", () => (r.deps.savedProfileView = () => undefined));
      const tried = r.tries.mock.calls.length;
      expect(r.workspace.connectionTarget.unreached).toBeUndefined();
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(r.tries).toHaveBeenCalledTimes(tried);
      await r.workspace.close();
    });
  });

  it("lets go of a lost profile, so its host key can be forgotten, and waits for the person (#2680)", async () => {
    const r = workspaceRig({ savedProfile: "lab" });
    Object.assign(r.deps, {
      savedProfileView: () => ({ name: "LAB", destination: "casey@lab", hostKeyPinned: true }),
      profileRetryMs: [1],
    });
    await r.workspace.connect();
    await r.workspace.releaseLostProfile("other", "x");
    expect(r.released).toEqual([]);
    await r.workspace.releaseLostProfile("lab", "Its host key was forgotten.");
    expect(r.released).toEqual(["lab"]);
    expect(r.workspace.subscription).toBeUndefined();
    const target = r.workspace.connectionTarget;
    expect(target.profile).toBeUndefined();
    expect(target.unreached).toEqual({
      id: "lab",
      name: "LAB",
      destination: "casey@lab",
      reason: "Its host key was forgotten.",
    });
    expect(r.deps.onDaemonGone).toHaveBeenCalledOnce();
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(r.opened).toEqual(["lab"]);
    await r.workspace.close();
  });

  it("switches to a profile through the probe, then back to a URL, releasing each tunnel when it stops being current", async () => {
    const r = workspaceRig();
    await r.workspace.connect();
    const saved: unknown[] = [];
    const targets = new ConnectionTarget({
      prepare: (request, source) => r.workspace.prepareConnection(request, source),
      save: (request) => saved.push(request),
      guard: async () => true,
      release: () => {},
    });
    await targets.connect({ profile: "lab" });
    expect(saved).toEqual([{ profile: "lab" }]);
    expect(r.workspace.connectionTarget.profile?.id).toBe("lab");
    // Reconnecting to the same profile takes a new lease before the old one goes.
    await targets.connect({ profile: "lab" });
    expect(r.released).toEqual(["lab"]);
    await targets.connect("http://localhost:7000");
    expect(r.released).toEqual(["lab", "lab"]);
    expect(r.workspace.connectionTarget.profile).toBeUndefined();
    expect(saved.at(-1)).toBe("http://localhost:7000");
    await r.workspace.close();
  });

  it("is steady only while nothing replaces the connection, and moves only its own stream (#2540)", async () => {
    const r = workspaceRig({ savedProfile: "lab" });
    await r.workspace.connect();
    expect(r.workspace.steady).toBe(true);
    const { client, subscription } = r.workspace;
    const reopen = vi.spyOn(subscription!, "reopen").mockResolvedValue(false);
    await expect(r.workspace.reopenStream(client)).resolves.toBe(false);
    const preparing = r.workspace.prepareConnection("http://localhost:7000");
    expect(r.workspace.steady).toBe(false);
    const candidate = await preparing;
    // Being asked who it is, and then on screen or given up.
    expect(r.workspace.steady).toBe(false);
    candidate.activate(await candidate.client.hello("test"));
    await r.workspace.ready();
    expect(r.workspace.steady).toBe(true);
    // The app has left it: nothing there hangs on its credential any more.
    await expect(r.workspace.reopenStream(client)).resolves.toBe(true);
    expect(reopen).toHaveBeenCalledOnce();
    await r.workspace.close();
    expect(r.workspace.steady).toBe(false);
  });

  it("keeps the current connection and closes the candidate tunnel when the probe fails", async () => {
    const r = workspaceRig({
      fetcher: async () =>
        new Response(
          JSON.stringify({ kind: "response", id: 1, ok: false, error: { code: "AUTH_INVALID", message: "x" } }),
        ),
    });
    await r.workspace.connect();
    const before = r.workspace.connectionTarget;
    const targets = new ConnectionTarget({
      prepare: (request, source) => r.workspace.prepareConnection(request, source),
      save: () => {
        throw new Error("must not save");
      },
      guard: async () => true,
      release: () => {},
    });
    const failure = await targets.connect({ profile: "lab" }).catch((error: unknown) => error);
    expect(connectionFailure(failure)).toContain("Import a new credential");
    expect(r.released).toEqual(["lab"]);
    expect(r.workspace.connectionTarget).toEqual(before);
    await r.workspace.close();
  });

  it("says when ssh works but no daemon listens on the server", async () => {
    const r = workspaceRig({ refused: true, fetcher: async () => Promise.reject(new TypeError("fetch failed")) });
    const targets = new ConnectionTarget({
      prepare: (request, source) => r.workspace.prepareConnection(request, source),
      save: () => {},
      guard: async () => true,
      release: () => {},
    });
    const failure = await targets.connect({ profile: "lab" }).catch((error: unknown) => error);
    expect(connectionFailure(failure)).toContain("no Orrery daemon is listening on its port 6722");
    expect(r.released).toEqual(["lab"]);
  });

  it("environment overrides still win over profiles", async () => {
    const targets = new ConnectionTarget({
      explicitUrl: "http://localhost:9",
      prepare: vi.fn(),
      save: vi.fn(),
      guard: async () => true,
      release: () => {},
    });
    await expect(targets.connect({ profile: "lab" })).rejects.toThrow("ORRERY_DAEMON_URL");
  });
});

describe("saved profile preference", () => {
  it("is exclusive with a saved URL and survives a restart", () => {
    const file = new PreferencesFile(join(mkdtempSync(join(tmpdir(), "orrery-prefs-")), "preferences.json"));
    file.saveDaemonUrl("http://localhost:2");
    file.saveDaemonProfile("other");
    file.saveDaemonProfile(null);
    expect(file.read()).not.toHaveProperty("daemonProfile");
    file.saveDaemonProfile("lab");
    expect(file.read()).toMatchObject({ daemonProfile: "lab" });
    expect(file.read().daemonUrl).toBeUndefined();
    file.write({ theme: "dark" });
    expect(file.read().daemonProfile).toBe("lab");
    file.saveDaemonUrl(null);
    expect(file.read().daemonProfile).toBeUndefined();
  });
});

describe("watched profiles preference (#882)", () => {
  it("is main-only, survives a renderer patch and a focus change, and refuses junk", () => {
    const file = new PreferencesFile(join(mkdtempSync(join(tmpdir(), "orrery-prefs-")), "preferences.json"));
    file.saveWatchedProfiles(["lab", "build-box", "lab"]);
    expect(file.read().watchedProfiles).toEqual(["lab", "build-box"]);
    // A renderer patch cannot name it, and writing anything else keeps it.
    file.write({ theme: "dark", watchedProfiles: ["evil"] });
    expect(file.read().watchedProfiles).toEqual(["lab", "build-box"]);
    // Focusing a profile is a separate choice from watching one.
    file.saveDaemonProfile("lab");
    expect(file.read().watchedProfiles).toEqual(["lab", "build-box"]);
    expect(() => file.saveWatchedProfiles(["../etc"])).toThrow();
    file.saveWatchedProfiles([]);
    expect(file.read()).not.toHaveProperty("watchedProfiles");
  });

  it("keeps the watched HTTPS connections as a list of their own (#1811)", () => {
    const file = new PreferencesFile(join(mkdtempSync(join(tmpdir(), "orrery-prefs-")), "preferences.json"));
    file.saveWatchedProfiles(["lab"]);
    file.saveWatchedHttps(["lab", "ingress", "lab"]);
    file.write({ theme: "dark", watchedHttps: ["evil"] });
    file.saveDaemonUrl("https://lab.example.com");
    expect(file.read()).toMatchObject({ watchedProfiles: ["lab"], watchedHttps: ["lab", "ingress"] });
    expect(() => file.saveWatchedHttps(["../etc"])).toThrow();
    file.saveWatchedHttps([]);
    expect(file.read()).not.toHaveProperty("watchedHttps");
    expect(file.read().watchedProfiles).toEqual(["lab"]);
  });
});

describe("automatic sign-in (#875)", () => {
  const pin = (dir: string, id = "lab") => {
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", id), `orrery-${id} ssh-ed25519 AAAA\n`);
  };

  it("issues a credential on the first connect, straight into the keychain slot", async () => {
    const { dir, profiles, server, tunnels } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    const lease = await profiles.open("lab");
    expect(server.commands).toHaveLength(1);
    const [command] = server.commands;
    expect(command!.slice(0, 3)).toEqual(["orrery", "auth", "issue"]);
    expect(command![3]).toMatch(/^desktop-casey-s-pc-[a-z2-7]{16}$/);
    expect(command![4]).toBe("--preset");
    // An ordinary profile is a bounded client; owner only by the person's choice (#1740).
    expect(command![5]).toBe("client");
    expect(command!.slice(-3)).toEqual(["--label", expect.stringMatching(/^orrery-app-lab-[0-9a-f]{16}$/), "--json"]);
    const expiresAt = command![command!.indexOf("--expires-at") + 1]!;
    expect(Date.parse(expiresAt) - Date.now()).toBeGreaterThan(89 * 24 * 3600_000);
    const [id] = server.live();
    const token = server.credentials.get(id!)!.token;
    expect(lease.auth.read()).toBe(token);
    // The token is in the sealed slot only: not in the profile, the record or the view.
    const vault = join(dir, "credentials", "vault");
    for (const file of [
      "profiles.json",
      join("credentials", "lab.json"),
      ...readdirSync(vault).map((f) => join(vault, f)),
    ])
      expect(readFileSync(join(file.startsWith(dir) ? "" : dir, file), "utf8")).not.toContain(token);
    expect(JSON.parse(readFileSync(join(dir, "credentials", "lab.json"), "utf8"))).toMatchObject({
      current: { credentialId: id, workspaceId: server.workspaceId },
    });
    expect(profiles.list()[0]).toMatchObject({ hasCredential: true, credentialExpiresAt: expiresAt });
    expect(JSON.stringify(profiles.list())).not.toContain(token);
    await lease.release();
    // The next connect reuses it.
    await (await profiles.open("lab")).release();
    expect(server.commands).toHaveLength(1);
    expect(tunnels).toHaveLength(2);
  });

  it("keeps an ordinary profile's client credential on reconnect: no owner token without opting in (#1740)", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    await (await profiles.open("lab")).release();
    const issued = server.commands.filter((c) => c[2] === "issue");
    expect(issued).toHaveLength(1);
    expect(issued[0]![issued[0]!.indexOf("--preset") + 1]).toBe("client");
    expect([...server.credentials.values()].map((c) => c.preset)).toEqual(["client"]);
  });

  it("signs in as the owner only once the person opts in, replacing the client credential (#1740)", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    const [client] = server.live();

    expect(profiles.save({ id: "lab", name: "Lab", destination: "lab", owner: true })).toMatchObject({ owner: true });
    const lease = await profiles.open("lab");
    const [owner] = server.live();
    expect(owner).not.toBe(client);
    expect(server.credentials.get(owner!)!.preset).toBe("owner");
    expect(server.credentials.get(client!)!.revoked).toBe(true);
    expect(lease.auth.read()).toBe(server.credentials.get(owner!)!.token);
    await lease.release();

    // Opting out again goes back to a client credential.
    profiles.save({ id: "lab", name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    const [back] = server.live();
    expect(readdirSync(join(dir, "credentials")).filter((n) => n.endsWith(".json"))).toEqual(["lab.json"]);
    expect(server.credentials.get(back!)!.preset).toBe("client");
    expect(server.credentials.get(owner!)!.revoked).toBe(true);
  });

  describe("an app from before the owner choice (0.9.0-rc.1) on the same files (#1740)", () => {
    /** RC1's profiles file: the same strict profile schema, with no `owner` field. */
    const Rc1ProfilesFile = z
      .object({ version: z.literal(1), profiles: z.array(ConnectionProfileSchema.omit({ owner: true }).strict()) })
      .strict();
    const rc1Profiles = (dir: string) =>
      Rc1ProfilesFile.parse(JSON.parse(readFileSync(join(dir, "profiles.json"), "utf8"))).profiles;
    /** RC1's record names: a profile id, then `.json`. */
    const rc1RecordName = /^([a-z0-9][a-z0-9-]{0,62})\.json$/;

    /** Another instance over the same files: the app reopened. */
    const reopen = (dir: string, server: FakeServer, extra: Partial<RemoteProfilesDeps> = {}) =>
      new RemoteProfiles({
        dir,
        cipher,
        hostname: "Casey's PC",
        tunnel: (options) =>
          new FakeTunnel(options, Promise.resolve("http://127.0.0.1:41000"), undefined, server) as unknown as SshTunnel,
        verify: async (_connect, _url, token) => server.answer(token),
        ...extra,
      });
    const owners = (profiles: RemoteProfiles) => profiles.list().map((p) => [p.id, p.owner ?? false] as const);
    const ownerToken = (server: FakeServer) =>
      [...server.credentials.values()].find((c) => c.preset === "owner")!.token;

    /** What RC1 does to sign a profile it sees as a client in: a client credential under the plain key. */
    const rc1SignsIn = async (dir: string, server: FakeServer, id: string, like: CredentialRecord) => {
      const issued = JSON.parse(
        server.run([
          "orrery",
          "auth",
          "issue",
          "desktop-casey-s-pc-older",
          "--preset",
          "client",
          "--expires-at",
          "2027-03-01T00:00:00.000Z",
          "--label",
          `orrery-app-${id}`,
          "--json",
        ]).stdout,
      ) as { token: string; credential: { id: string } };
      const slot = "rc1clientslot0000000";
      await new CredentialSlots(join(dir, "credentials", "vault"), cipher).write(slot, issued.token);
      writeFileSync(
        join(dir, "credentials", `${id}.json`),
        JSON.stringify({ version: 1, current: { ...like.current!, credentialId: issued.credential.id, slot } }),
      );
      return issued;
    };

    it("leaves the older app every client profile, and nothing that holds the owner token", async () => {
      const { dir, profiles, server } = store();
      profiles.save({ name: "Lab", destination: "lab", owner: true });
      profiles.save({ name: "Build", destination: "build" });
      await (await profiles.open("lab")).release();
      await (await profiles.open("build")).release();

      // RC1 reads its whole list with its strict schema: the client profile. The owner one is
      // not in it, so it cannot sign it in or change it.
      expect(rc1Profiles(dir).map((p) => p.id)).toEqual(["build"]);
      const names = readdirSync(join(dir, "credentials")).filter((n) => n.endsWith(".json"));
      expect(names.sort()).toEqual(["build.json", "lab--owner.json"]);
      // Valid RC1 record names, so its sweep reads them and keeps their slots.
      for (const name of names) expect(name).toMatch(rc1RecordName);

      // RC1's next save, with a profile of its own, keeps the files as they were for this app.
      writeFileSync(
        join(dir, "profiles.json"),
        JSON.stringify({
          version: 1,
          profiles: [...rc1Profiles(dir), { id: "spare", name: "Spare", destination: "spare", remotePort: 6722 }],
        }),
      );
      const back = reopen(dir, server);
      expect(owners(back)).toEqual([
        ["lab", true],
        ["build", false],
        ["spare", false],
      ]);
      const lease = await back.open("lab");
      expect(lease.auth.read()).toBe(ownerToken(server));
      await lease.release();
    });

    it("never carries the owner choice to a profile the older app made under the same id", async () => {
      const { dir, profiles, server } = store();
      profiles.save({ name: "Lab", destination: "lab", owner: true });
      await (await profiles.open("lab")).release();
      const owner = [...server.credentials.entries()].find(([, c]) => c.preset === "owner")![0];
      const ownerRecord = JSON.parse(
        readFileSync(join(dir, "credentials", "lab--owner.json"), "utf8"),
      ) as CredentialRecord;

      // RC1, which does not see it, adds an identical profile, which gets the same id, and signs in.
      writeFileSync(
        join(dir, "profiles.json"),
        JSON.stringify({ version: 1, profiles: [{ id: "lab", name: "Lab", destination: "lab", remotePort: 6722 }] }),
      );
      const rc1 = await rc1SignsIn(dir, server, "lab", ownerRecord);

      // This app: a client profile, on the older app's client credential; the owner one revoked.
      const back = reopen(dir, server);
      expect(owners(back)).toEqual([["lab", false]]);
      const lease = await back.open("lab");
      expect(lease.auth.read()).toBe(rc1.token);
      await lease.release();
      expect(server.credentials.get(owner)!.revoked).toBe(true);
      expect(existsSync(join(dir, "credentials", "lab--owner.json"))).toBe(false);
      // The next save drops the stale owner entry.
      back.save({ id: "lab", name: "Lab", destination: "lab" });
      expect(JSON.parse(readFileSync(join(dir, "owner-profiles.json"), "utf8")).profiles).toEqual([]);
    });

    it("withdraws owner before anything else: an interrupted Owner to Client save is a client", async () => {
      const { dir, profiles, server } = store();
      profiles.save({ name: "Lab", destination: "lab", owner: true });
      await (await profiles.open("lab")).release();
      const owner = [...server.credentials.entries()].find(([, c]) => c.preset === "owner")![0];

      let interrupt = false;
      const interrupted = reopen(dir, server, {
        beforeProfilesWrite: (file) => {
          if (interrupt && file === "owner-profiles") throw new Error("power cut");
        },
      });
      interrupt = true;
      expect(() => interrupted.save({ id: "lab", name: "Lab", destination: "lab" })).toThrow("power cut");

      const back = reopen(dir, server);
      expect(owners(back)).toEqual([["lab", false]]);
      // The next connect is a client: a client credential, the owner one revoked.
      await (await back.open("lab")).release();
      const live = server.live();
      expect(live.map((id) => server.credentials.get(id)!.preset)).toEqual(["client"]);
      expect(server.credentials.get(owner)!.revoked).toBe(true);
    });

    it.each([
      ["unreadable", (file: string) => writeFileSync(file, "{ not json")],
      ["invalid", (file: string) => writeFileSync(file, JSON.stringify({ version: 2, profiles: [] }))],
      ["missing", (file: string) => rmSync(file)],
    ] as const)("fails closed when an interrupted downgrade leaves the profile list %s", async (_kind, spoil) => {
      const { dir, profiles, server } = store();
      profiles.save({ name: "Lab", destination: "lab", owner: true });
      profiles.save({ name: "Build", destination: "build" });
      await (await profiles.open("lab")).release();
      const ownerSlot = server.live();
      let interrupt = false;
      const interrupted = reopen(dir, server, {
        beforeProfilesWrite: (file) => {
          if (interrupt && file === "owner-profiles") throw new Error("power cut");
        },
      });
      interrupt = true;
      expect(() => interrupted.save({ id: "lab", name: "Lab", destination: "lab" })).toThrow("power cut");
      // The list that says "lab" is a client again is lost.
      spoil(join(dir, "profiles.json"));
      const inventories = () =>
        ["profiles.json", "owner-profiles.json"].map((f) =>
          existsSync(join(dir, f)) ? readFileSync(join(dir, f), "utf8") : undefined,
        );
      const kept = inventories();

      const back = reopen(dir, server);
      // The owner profile is not offered, so nothing signs in with or issues an owner credential.
      expect(back.list().map((p) => p.id)).not.toContain("lab");
      await expect(back.open("lab")).rejects.toThrow();
      expect(server.live()).toEqual(ownerSlot);
      // Nothing rewrites the inventories from what could be read.
      expect(() => back.save({ name: "Spare", destination: "spare" })).toThrow("could not be read");
      expect(inventories()).toEqual(kept);
    });

    it("changes no profile while the owner list cannot be read", async () => {
      const { dir, profiles, server } = store();
      profiles.save({ name: "Lab", destination: "lab", owner: true });
      writeFileSync(join(dir, "owner-profiles.json"), "{ not json");
      const back = reopen(dir, server);
      expect(back.list()).toEqual([]);
      expect(() => back.save({ name: "Spare", destination: "spare" })).toThrow("could not be read");
      expect(readFileSync(join(dir, "owner-profiles.json"), "utf8")).toBe("{ not json");
    });

    it("grants owner last: an interrupted Client to Owner save is still a client", async () => {
      const { dir, server } = store();
      let writes = 0;
      let interruptAt = 0;
      const profiles = reopen(dir, server, {
        beforeProfilesWrite: () => {
          writes += 1;
          if (writes === interruptAt) throw new Error("power cut");
        },
      });
      profiles.save({ name: "Lab", destination: "lab" });
      // Each point of the save: before the owner file, and before the final list.
      for (const step of [2, 3]) {
        writes = 0;
        interruptAt = step;
        expect(() => profiles.save({ id: "lab", name: "Lab", destination: "lab", owner: true })).toThrow("power cut");
        expect(owners(reopen(dir, server))).toEqual([["lab", false]]);
      }
      interruptAt = 0;
      profiles.save({ id: "lab", name: "Lab", destination: "lab", owner: true });
      expect(owners(reopen(dir, server))).toEqual([["lab", true]]);
      expect(rc1Profiles(dir)).toEqual([]);
    });
  });

  it("refuses a profile that is both read only and the owner (#1740)", () => {
    const { profiles } = store();
    expect(() => profiles.save({ name: "Lab", destination: "lab", readOnly: true, owner: true })).toThrow(
      "either read only or as the owner",
    );
  });

  it("uses the profile's server command, workspace config and read-only preset", async () => {
    const { profiles, server } = store();
    profiles.save({
      name: "Lab",
      destination: "lab",
      serverCommand: "/opt/orrery/bin/orrery",
      serverConfig: "/srv/orrery/orrery.config.yaml",
      readOnly: true,
    });
    expect(() => profiles.save({ name: "Bad", destination: "lab", serverCommand: "orrery; rm -rf /" })).toThrow();
    expect(() => profiles.save({ name: "Bad", destination: "lab", serverConfig: "relative.yaml" })).toThrow();
    await (await profiles.open("lab")).release();
    const [command] = server.commands;
    expect(command![0]).toBe("/opt/orrery/bin/orrery");
    expect(command![command!.indexOf("--preset") + 1]).toBe("viewer");
    expect(command![command!.indexOf("--config") + 1]).toBe("/srv/orrery/orrery.config.yaml");
    expect(profiles.list()[0]).toMatchObject({ readOnly: true, serverCommand: "/opt/orrery/bin/orrery" });
  });

  it("issues one credential for concurrent first connects", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const [a, b] = await Promise.all([profiles.open("lab"), profiles.open("lab")]);
    expect(server.commands.filter((c) => c[2] === "issue")).toHaveLength(1);
    expect(a.auth.read()).toBe(b.auth.read());
    await a.release();
    await b.release();
  });

  it("renews before expiry while connected, and leases move to the new credential", async () => {
    let now = Date.now();
    const { profiles, server } = store(undefined, undefined, {
      credentialPolicy: { ttlMs: 10_000, renewBeforeMs: 4_000, checkEveryMs: 20 },
      now: () => now,
    });
    profiles.save({ name: "Lab", destination: "lab" });
    const lease = await profiles.open("lab");
    const first = lease.auth.read();
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(server.commands).toHaveLength(1);
    now += 7_000;
    // A new credential first, switched in once the daemon accepted it; then the old one revoked.
    await vi.waitFor(() => expect(server.commands.map((c) => c[2])).toEqual(["issue", "issue", "revoke"]));
    await vi.waitFor(() => expect(lease.auth.read()).not.toBe(first));
    expect(server.live()).toHaveLength(1);
    expect(server.credentials.get(server.live()[0]!)!.token).toBe(lease.auth.read());
    await lease.release();
    // Not connected: renewal waits for the next connect, which does it first.
    now += 7_000;
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(server.commands).toHaveLength(3);
    await (await profiles.open("lab")).release();
    expect(server.commands.map((c) => c[2])).toEqual(["issue", "issue", "revoke", "issue", "revoke"]);
    expect(server.live()).toHaveLength(1);
  });

  it("replaces a credential the daemon refuses once, then refuses clearly", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    // Revoked on the server by hand: the next connect issues a new one.
    server.credentials.get(server.live()[0]!)!.revoked = true;
    const lease = await profiles.open("lab");
    // The refused one is revoked too, in case it was only expired: nothing stale stays live.
    expect(server.commands.map((c) => c[2])).toEqual(["issue", "issue", "revoke"]);
    expect(server.verdict(lease.auth.read()!)).toBe("accepted");
    await lease.release();

    // Refused again and no new one can be issued: one attempt, then a refusal with the remedy.
    server.credentials.get(server.live()[0]!)!.revoked = true;
    server.fail = { code: 1, lines: ["error: the credentials file cannot be read"] };
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "credential-refused" });
    expect(server.commands.filter((c) => c[2] === "issue")).toHaveLength(3);
  });

  it("takes back a credential the daemon on the port does not know: another workspace", async () => {
    const { profiles, server, tunnels } = store();
    server.otherWorkspace = true;
    profiles.save({ name: "Lab", destination: "lab" });
    await expect(profiles.open("lab")).rejects.toMatchObject({
      code: "wrong-workspace",
      message: expect.stringContaining("workspace config"),
    });
    expect(server.commands.map((c) => c[2])).toEqual(["issue", "revoke"]);
    expect(server.live()).toEqual([]);
    expect(profiles.list()[0]!.hasCredential).toBe(false);
    expect(tunnels[0]!.closed).toBe(1);
  });

  it("names what is wrong on the server, with the remedy, and never its output", async () => {
    const { profiles, server, tunnels } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const cases: [number, string[], string, string][] = [
      [127, ["bash: line 1: orrery: command not found"], "cli-missing", "Install Orrery there"],
      [1, ["'orrery' is not recognized as an internal or external command"], "cli-missing", "full path"],
      [126, ["bash: line 1: /opt/orrery: Permission denied"], "cli-permission", "may run"],
      [1, ["error [CONFIG_INVALID]: /srv/x.yaml: bad"], "server-not-set-up", "workspace config"],
      [1, ["error: ENOENT: no such file or directory, open '/srv/x.yaml'"], "server-not-set-up", "Set up the daemon"],
      [1, ["error: EACCES: permission denied, open '/srv/auth/credentials.json'"], "cli-permission", "SSH user"],
      [1, ["something else secret-ish"], "cli-failed", "auth list"],
    ];
    for (const [code, lines, refusal, remedy] of cases) {
      server.fail = { code, lines };
      const error = await profiles.open("lab").catch((e: unknown) => e as Error & { code: string });
      expect(error).toMatchObject({ code: refusal, message: expect.stringContaining(remedy) });
      expect((error as Error).message).not.toContain(lines[0]!);
    }
    // Output that is not Orrery's JSON is a failure too, never a stored token.
    server.fail = undefined;
    const real = server.run.bind(server);
    vi.spyOn(server, "run").mockImplementation((command) =>
      command[2] === "issue" ? { code: 0, stdout: "orrery_live_x", serverLines: [] } : real(command),
    );
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(profiles.list()[0]!.hasCredential).toBe(false);
    expect(tunnels.every((tunnel) => tunnel.closed === 1)).toBe(true);
  });

  it("revokes the server's credential when the profile is removed, and says when it could not", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    // Pinned when the credential is issued: it is bound to that key.
    pin(dir);
    await (await profiles.open("lab")).release();
    await expect(profiles.remove("lab")).resolves.toBe("revoked");
    expect(server.live()).toEqual([]);
    expect(server.commands.at(-1)!.slice(0, 3)).toEqual(["orrery", "auth", "revoke"]);
    expect(existsSync(join(dir, "credentials", "lab.json"))).toBe(false);

    profiles.save({ name: "Lab", destination: "lab" });
    pin(dir);
    await (await profiles.open("lab")).release();
    server.fail = { code: 255, lines: [] };
    await expect(profiles.remove("lab")).resolves.toBe("not-reached");
    expect(profiles.list()).toEqual([]);

    // Never revoke through a server whose pins now vouch for another key than the one the
    // credential was issued through: that is not the server it was issued by.
    server.fail = undefined;
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    writeFileSync(join(dir, "known_hosts", "lab"), "orrery-lab ssh-ed25519 AAAAANOTHERKEY\n");
    const before = server.commands.length;
    await expect(profiles.remove("lab")).resolves.toBe("not-reached");
    expect(server.commands).toHaveLength(before);
  });

  it("issues a new credential when the preset changes, and revokes the old one", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    const [old] = server.live();
    expect(profiles.save({ id: "lab", name: "Lab", destination: "lab", readOnly: true }).hasCredential).toBe(false);
    await (await profiles.open("lab")).release();
    expect(server.commands.map((c) => c[2])).toEqual(["issue", "issue", "revoke"]);
    expect(server.commands[1]).toContain("viewer");
    expect(server.live()).not.toContain(old);
    expect(server.live()).toHaveLength(1);
  });

  it("keeps an imported credential the daemon accepts, and never renews it", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await profiles.importCredential("lab", TOKEN);
    expect(profiles.list()[0]).toMatchObject({ credentialImported: true });
    await (await profiles.open("lab")).release();
    expect(server.commands).toEqual([]);
  });
});

describe("automatic sign-in keeps every credential accounted for (#875 review)", () => {
  const pin = (dir: string) => {
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), "orrery-lab ssh-ed25519 AAAA\n");
  };
  const subs = (server: FakeServer) => server.commands.map((c) => c[2]);

  it("stages a credential until the daemon confirms it, then switches without issuing again", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    server.silent = true;
    await (await profiles.open("lab")).release();
    expect(profiles.list()[0]!.hasCredential).toBe(false);
    server.silent = false;
    const lease = await profiles.open("lab");
    expect(subs(server)).toEqual(["issue"]);
    expect(server.verdict(lease.auth.read()!)).toBe("accepted");
    await lease.release();

    // A renewal the daemon cannot confirm keeps the current credential in use.
    let now = Date.now() + 80 * 24 * 3600_000;
    const later = store(undefined, undefined, { now: () => now });
    later.profiles.save({ name: "Lab", destination: "lab" });
    now = Date.now();
    const first = await later.profiles.open("lab");
    const token = first.auth.read();
    await first.release();
    now += 80 * 24 * 3600_000;
    later.server.silent = true;
    const renewing = await later.profiles.open("lab");
    expect(renewing.auth.read()).toBe(token);
    await renewing.release();
    expect(subs(later.server)).toEqual(["issue", "issue"]);
    later.server.silent = false;
    const settled = await later.profiles.open("lab");
    expect(settled.auth.read()).not.toBe(token);
    expect(subs(later.server)).toEqual(["issue", "issue", "revoke"]);
    await settled.release();
  });

  it("never uses or loses a credential the keychain could not keep", async () => {
    let broken = false;
    const failing: SecretCipher = {
      ...cipher,
      encryptString: (value) => {
        if (broken) throw new Error("keychain locked");
        return cipher.encryptString(value);
      },
    };
    const { profiles, server } = store(undefined, undefined, { cipher: failing });
    profiles.save({ name: "Lab", destination: "lab" });
    broken = true;
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "store-failed" });
    // Taken back on the server at once: nothing live that nobody holds.
    expect(subs(server)).toEqual(["issue", "revoke"]);
    expect(server.live()).toEqual([]);
    broken = false;
    await (await profiles.open("lab")).release();
    expect(server.live()).toHaveLength(1);
  });

  it("revokes a credential where it was issued after the workspace config changes", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab", serverConfig: "/srv/a/orrery.config.yaml" });
    await (await profiles.open("lab")).release();
    const [old] = server.live();
    expect(
      profiles.save({ id: "lab", name: "Lab", destination: "lab", serverConfig: "/srv/b/orrery.config.yaml" }),
    ).toMatchObject({ hasCredential: false, pendingRevocations: 1 });
    await (await profiles.open("lab")).release();
    const revoke = server.commands.find((c) => c[2] === "revoke")!;
    expect(revoke.at(-1)).toBe(old);
    expect(revoke[revoke.indexOf("--config") + 1]).toBe("/srv/a/orrery.config.yaml");
    expect(server.commands[1]![server.commands[1]!.indexOf("--config") + 1]).toBe("/srv/b/orrery.config.yaml");
    expect(profiles.list()[0]).not.toHaveProperty("pendingRevocations");
  });

  it("keeps a credential from another server on the list, and says so on removal", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    profiles.save({ id: "lab", name: "Lab", destination: "other" });
    expect(profiles.list()[0]).toMatchObject({ hasCredential: false, pendingRevocations: 1 });
    await (await profiles.open("lab")).release();
    // Never sent to the new server: it was not issued there.
    expect(subs(server)).toEqual(["issue", "issue"]);
    expect(profiles.list()[0]).toMatchObject({ pendingRevocations: 1 });
    pin(dir);
    await expect(profiles.remove("lab")).resolves.toBe("not-reached");
  });

  it("never replaces an imported credential, and keeps revoking what Orrery issued before it", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    const [issued] = server.live();
    await profiles.importCredential("lab", TOKEN);
    expect(profiles.list()[0]).toMatchObject({ credentialImported: true, pendingRevocations: 1 });
    const lease = await profiles.open("lab");
    expect(lease.auth.read()).toBe(TOKEN);
    await lease.release();
    expect(server.credentials.get(issued!)!.revoked).toBe(true);

    server.accepted.clear();
    await expect(profiles.open("lab")).rejects.toMatchObject({
      code: "imported-refused",
      message: expect.stringContaining("Use automatic sign-in"),
    });
    expect(subs(server)).toEqual(["issue", "revoke"]);
    profiles.useAutomaticSignIn("lab");
    await (await profiles.open("lab")).release();
    expect(subs(server)).toEqual(["issue", "revoke", "issue"]);
    expect(profiles.list()[0]).not.toHaveProperty("credentialImported");
  });

  it("refuses edits, imports, resets and connects while a removal is revoking", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    pin(dir);
    await (await profiles.open("lab")).release();
    let release!: () => void;
    server.gate = new Promise<void>((resolve) => (release = resolve));
    const removing = profiles.remove("lab");
    expect(() => profiles.save({ id: "lab", name: "Lab", destination: "elsewhere" })).toThrow("being removed");
    await expect(profiles.importCredential("lab", TOKEN)).rejects.toThrow("being removed");
    expect(() => profiles.forgetHostKey("lab")).toThrow("being removed");
    expect(() => profiles.useAutomaticSignIn("lab")).toThrow("being removed");
    await expect(profiles.open("lab")).rejects.toThrow("being removed");
    await expect(profiles.remove("lab")).rejects.toThrow("being removed");
    release();
    await expect(removing).resolves.toBe("revoked");
    expect(server.live()).toEqual([]);
  });

  it("never stores a credential whose answer names another principal, and takes back its own", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const real = server.run.bind(server);
    vi.spyOn(server, "run").mockImplementation((command) => {
      const result = real(command);
      if (command[2] !== "issue") return result;
      const parsed = JSON.parse(result.stdout) as { token: string; credential: { id: string; principal: string } };
      return {
        ...result,
        stdout: JSON.stringify({ ...parsed, credential: { ...parsed.credential, principal: "root" } }),
      };
    });
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(subs(server)).toEqual(["issue", "list", "revoke"]);
    expect(server.live()).toEqual([]);
    expect(profiles.list()[0]!.hasCredential).toBe(false);
  });
});

describe("a sign-in that fails leaves no credential on the server", () => {
  const subs = (server: FakeServer) => server.commands.map((c) => c[2]);
  const attempts = (dir: string): unknown[] => {
    const file = join(dir, "sign-in-attempts.json");
    return existsSync(file) ? (JSON.parse(readFileSync(file, "utf8")) as { attempts: unknown[] }).attempts : [];
  };

  it.each([false, true])(
    "takes back what was issued when the shell prints text around it (owner: %s)",
    async (owner) => {
      const { dir, profiles, server } = store();
      profiles.save({ name: "Lab", destination: "lab", ...(owner ? { owner: true } : {}) });
      server.shellNoise = "Welcome to lab\n[1] today: {backups}\n";
      for (let i = 0; i < 3; i++) await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
      expect(server.credentials.size).toBe(3);
      expect(server.live()).toEqual([]);
      expect(attempts(dir)).toEqual([]);
      expect(profiles.list()[0]).toMatchObject({ hasCredential: false });
      server.shellNoise = "";
      await (await profiles.open("lab")).release();
      expect(server.live()).toHaveLength(1);
    },
  );

  it("takes it back when the command prints the credential and then fails", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const real = server.run.bind(server);
    vi.spyOn(server, "run").mockImplementation((command) => {
      const result = real(command);
      return command[2] === "issue" ? { ...result, code: 1 } : result;
    });
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(server.live()).toEqual([]);
  });

  it("finds it in the server's list when the answer holds no token", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const real = server.run.bind(server);
    vi.spyOn(server, "run").mockImplementation((command) => {
      const result = real(command);
      return command[2] === "issue" ? { ...result, stdout: "" } : result;
    });
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(subs(server)).toEqual(["issue", "list", "revoke"]);
    expect(server.live()).toEqual([]);
    expect(attempts(dir)).toEqual([]);
  });

  it("keeps it on the list to revoke when it cannot be taken back at once, and revokes it later", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    server.shellNoise = "Welcome\n";
    const real = server.run.bind(server);
    const spy = vi
      .spyOn(server, "run")
      .mockImplementation((command) =>
        command[2] === "revoke" ? { code: 1, stdout: "", serverLines: ["error: disk full"] } : real(command),
      );
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(server.live()).toHaveLength(1);
    expect(profiles.list()[0]).toMatchObject({ pendingRevocations: 1 });
    spy.mockRestore();
    server.shellNoise = "";
    await (await profiles.open("lab")).release();
    expect(server.live()).toEqual(["cred00000002"]);
    expect(profiles.list()[0]).not.toHaveProperty("pendingRevocations");
  });

  it("revokes what a lost connection left, on the next connect, also after a restart", async () => {
    const first = store();
    first.profiles.save({ name: "Lab", destination: "lab", owner: true });
    first.server.loseAnswers = 1;
    await expect(first.profiles.open("lab")).rejects.toThrow();
    expect(first.server.live()).toEqual(["cred00000001"]);
    expect(attempts(first.dir)).toHaveLength(1);
    expect(readFileSync(join(first.dir, "sign-in-attempts.json"), "utf8")).not.toContain("orca1.");

    // Another app on the same files.
    const again = store(undefined, undefined, { dir: first.dir });
    for (const [id, credential] of first.server.credentials) again.server.credentials.set(id, credential);
    (again.server as unknown as { next: number }).next = 1;
    await (await again.profiles.open("lab")).release();
    expect(subs(again.server)).toEqual(["list", "revoke", "issue"]);
    expect(again.server.live()).toEqual(["cred00000002"]);
    expect(attempts(first.dir)).toEqual([]);
    // Settled: later connects ask nothing more.
    await (await again.profiles.open("lab")).release();
    expect(subs(again.server)).toHaveLength(3);
  });

  it("revokes only what that sign-in asked for, never another credential of the same profile", async () => {
    let now = Date.now();
    const { profiles, server } = store(undefined, undefined, { now: () => now });
    profiles.save({ name: "Lab", destination: "lab" });
    server.loseAnswers = 1;
    await expect(profiles.open("lab")).rejects.toThrow();
    const lost = server.credentials.get("cred00000001")!;
    // As a second copy of this app's settings would hold: same principal, asked for in the same millisecond.
    server.credentials.set("other0000001", {
      ...lost,
      token: "orca1.other0000001.x",
      label: "orrery-app-lab-0123456789abcdef",
    });
    server.credentials.set("other0000002", { ...lost, token: "orca1.other0000002.x", label: "orrery-app-lab" });
    now += 1000;
    await (await profiles.open("lab")).release();
    expect(server.live().sort()).toEqual(["cred00000002", "other0000001", "other0000002"]);
  });

  it("looks again later when the lost command may still issue, and stops once it no longer can", async () => {
    let now = Date.now();
    const { dir, profiles, server } = store(undefined, undefined, { now: () => now });
    profiles.save({ name: "Lab", destination: "lab" });
    const real = server.run.bind(server);
    const spy = vi.spyOn(server, "run").mockImplementationOnce(() => {
      throw new TunnelRefusal("timeout");
    });
    await expect(profiles.open("lab")).rejects.toThrow();
    spy.mockRestore();
    now += 1000;
    await (await profiles.open("lab")).release();
    expect(attempts(dir)).toHaveLength(1);
    // The slow command finished after all.
    const [, , , principal] = server.commands.find((c) => c[2] === "issue")!;
    const lost = (attempts(dir) as { expiresAt: string; label: string }[])[0]!;
    real(["orrery", "auth", "issue", principal!, "--expires-at", lost.expiresAt, "--label", lost.label, "--json"]);
    expect(server.live()).toHaveLength(2);
    now += 60_000;
    await (await profiles.open("lab")).release();
    expect(server.live()).toHaveLength(1);
    expect(attempts(dir)).toEqual([]);
  });

  it("removing the profile revokes what a lost connection left, and says when it could not", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    server.loseAnswers = 1;
    await expect(profiles.open("lab")).rejects.toThrow();
    await expect(profiles.remove("lab")).resolves.toBe("revoked");
    expect(server.live()).toEqual([]);

    profiles.save({ name: "Lab", destination: "lab" });
    server.loseAnswers = 2;
    await expect(profiles.open("lab")).rejects.toThrow();
    await expect(profiles.remove("lab")).resolves.toBe("not-reached");
    expect(attempts(dir)).toEqual([]);
  });

  /** Every `issue` answers as `change` makes it; everything else as the server does. */
  const answerIssue = (server: FakeServer, change: (result: RemoteResult) => RemoteResult) => {
    const real = server.run.bind(server);
    return vi
      .spyOn(server, "run")
      .mockImplementation((command) => (command[2] === "issue" ? change(real(command)) : real(command)));
  };
  const other = { token: "orca1.unrelated001.x", principal: "ci-runner", expiresAt: "2027-06-01T00:00:00.000Z" };

  it.each([0, 1])("never revokes another credential named in an answer it cannot use (exit %s)", async (code) => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    server.credentials.set("unrelated001", { ...other, revoked: false, label: "ci" });
    // The shell prints someone else's credential: before this one's answer, then alone.
    const spy = answerIssue(server, (result) => ({ ...result, code, stdout: `${other.token}\n${result.stdout}` }));
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(server.live()).toEqual(["unrelated001"]);
    spy.mockRestore();
    answerIssue(server, () => ({ code, stdout: `${other.token}\n`, serverLines: [] }));
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(server.credentials.size).toBe(3);
    expect(server.live()).toEqual(["unrelated001"]);
    expect(server.commands.filter((c) => c[2] === "revoke").map((c) => c.at(-1))).toEqual([
      "cred00000001",
      "cred00000002",
    ]);
    expect(attempts(dir)).toEqual([]);
  });

  it("never revokes the profile's own credential named in a failed renewal's answer", async () => {
    let now = Date.now();
    const { profiles, server } = store(undefined, undefined, { now: () => now });
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    const { token } = server.credentials.get("cred00000001")!;
    now += 80 * 24 * 3600_000;
    answerIssue(server, () => ({ code: 0, stdout: `${token}\n`, serverLines: [] }));
    const lease = await profiles.open("lab");
    expect(lease.auth.read()).toBe(token);
    await lease.release();
    expect(server.live()).toEqual(["cred00000001"]);
  });

  it("settles two attempts asked for in the same millisecond each by its own label", async () => {
    const now = Date.now();
    const { dir, profiles, server } = store(undefined, undefined, { now: () => now });
    profiles.save({ name: "Lab", destination: "lab" });
    server.loseAnswers = 1;
    await expect(profiles.open("lab")).rejects.toThrow();
    // The list cannot be read, so the first one stays while the second is lost too.
    server.loseAnswers = 2;
    await expect(profiles.open("lab")).rejects.toThrow();
    const kept = attempts(dir) as { label: string; expiresAt: string }[];
    expect(new Set(kept.map((a) => a.expiresAt)).size).toBe(1);
    expect(new Set(kept.map((a) => a.label)).size).toBe(2);
    await (await profiles.open("lab")).release();
    expect(server.live()).toEqual(["cred00000003"]);
    expect(attempts(dir)).toEqual([]);
  });

  it("keeps the attempt when the credential can be neither revoked nor put on the list to revoke", async () => {
    let broken = true;
    const { dir, profiles, server } = store(undefined, undefined, {
      beforeRecordWrite: () => {
        if (broken) throw new Error("disk full");
      },
    });
    profiles.save({ name: "Lab", destination: "lab" });
    const real = server.run.bind(server);
    const spy = vi
      .spyOn(server, "run")
      .mockImplementation((command) =>
        command[2] === "revoke" ? { code: 1, stdout: "", serverLines: ["error: disk full"] } : real(command),
      );
    // Issued and read, but its record cannot be written.
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "store-failed" });
    expect(attempts(dir)).toHaveLength(1);
    // Issued, and its answer cannot be read.
    server.shellNoise = "Welcome\n";
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(attempts(dir)).toHaveLength(2);
    expect(server.live()).toHaveLength(2);
    broken = false;
    spy.mockRestore();
    server.shellNoise = "";
    await (await profiles.open("lab")).release();
    expect(server.live()).toEqual(["cred00000003"]);
    expect(attempts(dir)).toEqual([]);
  });

  it("asks the server's list after any failure that may follow issuing, and keeps the attempt without it", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const spy = answerIssue(server, () => ({ code: 1, stdout: "", serverLines: ["error: write EPIPE"] }));
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(server.live()).toEqual([]);
    expect(attempts(dir)).toEqual([]);
    spy.mockRestore();
    // Neither the answer nor the list can be read.
    const real = server.run.bind(server);
    const blind = vi.spyOn(server, "run").mockImplementation((command) => {
      const result = real(command);
      return { code: 1, stdout: "", serverLines: command[2] === "issue" ? [] : result.serverLines };
    });
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(attempts(dir)).toHaveLength(1);
    expect(server.live()).toEqual(["cred00000002"]);
    blind.mockRestore();
    await (await profiles.open("lab")).release();
    expect(server.live()).toEqual(["cred00000003"]);
  });

  it("asks the list also when the shell says there is no such command, which a wrapper may after issuing", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const spy = answerIssue(server, () => ({ code: 126, stdout: "", serverLines: [] }));
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-permission" });
    expect(subs(server)).toEqual(["issue", "list", "revoke"]);
    expect(server.live()).toEqual([]);
    spy.mockRestore();
    // No command at all: nothing says what was issued, so the attempt stays until the list does.
    server.clis = [];
    for (let i = 0; i < 34; i++) await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-missing" });
    expect(attempts(dir)).toHaveLength(32);
    server.clis = undefined;
    await (await profiles.open("lab")).release();
    expect(server.live()).toEqual(["cred00000002"]);
  });

  it.each(["label", "expiresAt"] as const)(
    "never stores or revokes the credential of a readable answer with another %s",
    async (field) => {
      const { dir, profiles, server } = store();
      profiles.save({ name: "Lab", destination: "lab" });
      // An older answer for this same installation, for a credential in use elsewhere.
      let stale: { token: string; credential: Record<string, string> } | undefined;
      const spy = answerIssue(server, (result) => {
        const { credential } = JSON.parse(result.stdout) as { credential: Record<string, string> };
        const old = {
          label: "orrery-app-lab-0123456789abcdef",
          expiresAt: "2027-06-01T00:00:00.000Z",
        };
        stale = {
          token: "orca1.earlier00001.x",
          credential: { ...credential, id: "earlier00001", [field]: old[field] },
        };
        server.credentials.set("earlier00001", {
          token: stale.token,
          principal: credential.principal!,
          ...old,
          revoked: false,
        });
        return { ...result, stdout: JSON.stringify(stale) };
      });
      await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
      expect(server.live()).toEqual(["earlier00001"]);
      expect(profiles.list()[0]).toMatchObject({ hasCredential: false });
      expect(attempts(dir)).toEqual([]);
      spy.mockRestore();
    },
  );

  it.each([false, true])(
    "keeps the current credential when a renewal answers with it (records cannot be written: %s)",
    async (broken) => {
      let now = Date.now();
      let fail = false;
      const { dir, profiles, server } = store(undefined, undefined, {
        now: () => now,
        beforeRecordWrite: () => {
          if (fail) throw new Error("disk full");
        },
      });
      profiles.save({ name: "Lab", destination: "lab" });
      await (await profiles.open("lab")).release();
      const { token } = server.credentials.get("cred00000001")!;
      now += 80 * 24 * 3600_000;
      fail = broken;
      // Everything as this attempt asked, but the credential is the one in use.
      answerIssue(server, (result) => {
        const { credential } = JSON.parse(result.stdout) as { credential: object };
        return { ...result, stdout: JSON.stringify({ token, credential: { ...credential, id: "cred00000001" } }) };
      });
      const lease = await profiles.open("lab");
      expect(lease.auth.read()).toBe(token);
      await lease.release();
      // The one it did issue is found by its label and revoked.
      expect(server.live()).toEqual(["cred00000001"]);
      expect(attempts(dir)).toEqual([]);
    },
  );

  it("asks for no more at the limit of unsettled attempts, and drops none for a new one", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const real = server.run.bind(server);
    const spy = vi.spyOn(server, "run").mockImplementation((command) => {
      real(command);
      return { code: 1, stdout: "", serverLines: [] };
    });
    for (let i = 0; i < 34; i++) await expect(profiles.open("lab")).rejects.toMatchObject({ code: "cli-failed" });
    expect(server.credentials.size).toBe(32);
    expect(attempts(dir)).toHaveLength(32);
    spy.mockRestore();
    await (await profiles.open("lab")).release();
    expect(server.live()).toEqual(["cred00000033"]);
    expect(attempts(dir)).toEqual([]);
  });

  it("asks for no credential while the attempt cannot be recorded, and still connects with one it has", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    mkdirSync(join(dir, "sign-in-attempts.json"));
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "store-failed" });
    expect(server.credentials.size).toBe(0);
    rmSync(join(dir, "sign-in-attempts.json"), { recursive: true });
    await (await profiles.open("lab")).release();
    // Never replaced by a new file: it may name attempts that are not settled.
    writeFileSync(join(dir, "sign-in-attempts.json"), "{");
    await (await profiles.open("lab")).release();
    await expect(profiles.remove("lab")).resolves.toBe("not-reached");
    expect(readFileSync(join(dir, "sign-in-attempts.json"), "utf8")).toBe("{");
    expect(server.live()).toEqual([]);
  });
});

describe("credentials are bound to the server's keys and this installation (#875 review 2)", () => {
  const pinKey = (dir: string, key: string) => {
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), `orrery-lab ssh-ed25519 ${key}\n`);
  };
  const subs = (server: FakeServer) => server.commands.map((c) => c[2]);

  it("quarantines credentials on a pin reset: never sent under the new key, revoked only under the old", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    pinKey(dir, "AAAAoldkey");
    const lease = await profiles.open("lab");
    const old = lease.auth.read()!;
    await lease.release();

    profiles.forgetHostKey("lab");
    expect(profiles.list()[0]).toMatchObject({ hasCredential: false, pendingRevocations: 1 });
    // Another key answers now: a new credential, and the old token goes nowhere near it.
    pinKey(dir, "AAAAnewkey");
    const fresh = await profiles.open("lab");
    expect(fresh.auth.read()).not.toBe(old);
    await fresh.release();
    expect(subs(server)).toEqual(["issue", "issue"]);
    expect(profiles.list()[0]).toMatchObject({ pendingRevocations: 1 });

    // A pin that changed underneath (not through a reset) quarantines just the same.
    pinKey(dir, "AAAAthirdkey");
    await (await profiles.open("lab")).release();
    expect(subs(server)).toEqual(["issue", "issue", "issue"]);
    expect(profiles.list()[0]).toMatchObject({ pendingRevocations: 2 });
  });

  it("asks for an imported credential again after its server's key was reset", async () => {
    const { dir, profiles } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    pinKey(dir, "AAAAoldkey");
    await profiles.importCredential("lab", TOKEN);
    await (await profiles.open("lab")).release();
    profiles.forgetHostKey("lab");
    expect(profiles.list()[0]).toMatchObject({ hasCredential: true, credentialImported: true });
    pinKey(dir, "AAAAnewkey");
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "imported-reauthorize" });
    // Importing it again is the person's authorization for the new key.
    await profiles.importCredential("lab", TOKEN);
    const lease = await profiles.open("lab");
    expect(lease.auth.read()).toBe(TOKEN);
    await lease.release();
    // And a key that changes under the import without a reset is refused too.
    pinKey(dir, "AAAAthirdkey");
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "imported-reauthorize" });
  });

  it("switches in a credential only when the daemon names its workspace", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    server.anonymous = true;
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "unverified" });
    // Taken back, nothing in the slot.
    expect(subs(server)).toEqual(["issue", "revoke"]);
    expect(server.live()).toEqual([]);
    expect(profiles.list()[0]!.hasCredential).toBe(false);

    // Bound to a workspace, a credential is refused by a daemon that no longer names one.
    server.anonymous = false;
    await (await profiles.open("lab")).release();
    server.anonymous = true;
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "unverified" });
  });

  it("names each installation in its principal, even on machines with the same name", async () => {
    const a = store();
    const b = store();
    for (const { profiles } of [a, b]) {
      profiles.save({ name: "Lab", destination: "lab" });
      await (await profiles.open("lab")).release();
    }
    const principal = (server: FakeServer) => server.commands[0]![3]!;
    expect(principal(a.server)).toMatch(/^desktop-casey-s-pc-[a-z2-7]{16}$/);
    expect(principal(b.server)).toMatch(/^desktop-casey-s-pc-[a-z2-7]{16}$/);
    expect(principal(a.server)).not.toBe(principal(b.server));
    // Durable: the same installation keeps its id across restarts.
    expect(installationId(a.dir)).toBe(principal(a.server).slice(-16));
    expect(installationId(a.dir)).toBe(installationId(a.dir));
    // Within the daemon's principal rules, whatever the host name.
    const long = principalFor("A".repeat(200) + ".example.com", installationId(a.dir));
    expect(long.length).toBeLessThanOrEqual(64);
    expect(long).toMatch(/^[A-Za-z0-9][A-Za-z0-9._@-]{0,63}$/);
    expect(principalFor("---", installationId(a.dir))).toMatch(/^desktop-computer-/);
    expect(() => principalFor("pc", "short")).toThrow();
  });
});

describe("a credential changes role only in one record commit (#875 review 3)", () => {
  /** A store whose record writes can be interrupted, and a restart of it on the same files. */
  function interruptible() {
    let interrupt: ((record: CredentialRecord) => boolean) | undefined;
    const made = store(undefined, undefined, {
      beforeRecordWrite: (_id, record) => {
        if (interrupt?.(record)) throw new Error("interrupted");
      },
    });
    const restart = () =>
      new RemoteProfiles({
        dir: made.dir,
        cipher,
        hostname: "Casey's PC",
        tunnel: (options) =>
          new FakeTunnel(
            options,
            Promise.resolve("http://127.0.0.1:41000"),
            undefined,
            made.server,
          ) as unknown as SshTunnel,
        verify: async (_connect, _url, token) => made.server.answer(token),
      });
    return { ...made, restart, interruptWhen: (when?: (record: CredentialRecord) => boolean) => (interrupt = when) };
  }
  const vaultFiles = (dir: string) => readdirSync(join(dir, "credentials", "vault")).sort();

  it("an interrupted import leaves the managed credential as it was, and a manual one is never managed", async () => {
    const { dir, profiles, server, restart, interruptWhen } = interruptible();
    profiles.save({ name: "Lab", destination: "lab" });
    const lease = await profiles.open("lab");
    const managed = lease.auth.read();
    await lease.release();
    const before = vaultFiles(dir);

    interruptWhen((record) => record.imported !== undefined);
    await expect(profiles.importCredential("lab", TOKEN)).rejects.toThrow("could not be stored");
    interruptWhen(undefined);
    // After a restart: the same managed credential, its record, and no stray slot.
    const again = restart();
    expect(again.list()[0]).toMatchObject({ hasCredential: true });
    expect(again.list()[0]).not.toHaveProperty("credentialImported");
    expect(vaultFiles(dir)).toEqual(before);
    const kept = await again.open("lab");
    expect(kept.auth.read()).toBe(managed);
    await kept.release();

    // Committed: the import is the person's, after any restart, and Orrery never manages it.
    await again.importCredential("lab", TOKEN);
    const third = restart();
    expect(third.list()[0]).toMatchObject({ credentialImported: true, pendingRevocations: 1 });
    const imported = await third.open("lab");
    expect(imported.auth.read()).toBe(TOKEN);
    await imported.release();
    expect(server.commands.filter((c) => c[2] === "issue")).toHaveLength(1);
    expect(JSON.parse(readFileSync(join(dir, "credentials", "lab.json"), "utf8"))).not.toHaveProperty("current");
  });

  it("an interrupted promotion keeps the previous credential current and the new one only staged", async () => {
    let now = Date.now();
    const { dir, profiles, server, restart, interruptWhen } = interruptible();
    profiles.save({ name: "Lab", destination: "lab" });
    const opened = await profiles.open("lab");
    const first = opened.auth.read();
    await opened.release();
    const firstId = server.live()[0]!;

    // Renewal due; the commit that would make the new one current is interrupted.
    (profiles as unknown as { deps: { now: () => number } }).deps.now = () => now;
    now += 80 * 24 * 3600_000;
    interruptWhen((record) => record.current !== undefined && record.current.credentialId !== firstId);
    const during = await profiles.open("lab");
    expect(during.auth.read()).toBe(first);
    await during.release();
    interruptWhen(undefined);
    // The old one is still live on the server and current; the new one staged, never used.
    expect(server.live()).toContain(firstId);
    const record = JSON.parse(readFileSync(join(dir, "credentials", "lab.json"), "utf8")) as CredentialRecord;
    expect(record.current?.credentialId).toBe(firstId);
    expect(record.next).toBeDefined();
    expect(vaultFiles(dir)).toHaveLength(2);

    // After a restart the staged one is settled: switched in, then the old one revoked.
    const again = restart();
    const settled = await again.open("lab");
    expect(settled.auth.read()).not.toBe(first);
    await settled.release();
    expect(server.live()).not.toContain(firstId);
    expect(server.commands.filter((c) => c[2] === "issue")).toHaveLength(2);
    expect(vaultFiles(dir)).toHaveLength(1);
  });

  it("an interrupted first sign-in leaves nothing current, and the next connect finishes it", async () => {
    const { profiles, server, restart, interruptWhen } = interruptible();
    profiles.save({ name: "Lab", destination: "lab" });
    interruptWhen((record) => record.current !== undefined);
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "store-failed" });
    interruptWhen(undefined);
    const again = restart();
    expect(again.list()[0]!.hasCredential).toBe(false);
    await (await again.open("lab")).release();
    expect(server.commands.map((c) => c[2])).toEqual(["issue"]);
    expect(again.list()[0]!.hasCredential).toBe(true);
  });

  it("moves a credential imported before automatic sign-in into its own slot, as an import", async () => {
    const { dir, profiles } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await new CredentialSlots(join(dir, "credentials"), cipher).write("lab", TOKEN);
    expect(profiles.list()[0]).toMatchObject({ hasCredential: true, credentialImported: true });
    expect(existsSync(join(dir, "credentials", "lab.credential"))).toBe(false);
    expect(readdirSync(join(dir, "credentials", "vault"))).toHaveLength(1);
  });
});

describe("credentials travel only through verified keys, and no slot is swept on doubt (#875 review 4)", () => {
  const recordFile = (dir: string) => join(dir, "credentials", "lab.json");

  it("a lease sends its credential only on streams sealed with the keys the credential is bound to", async () => {
    const { dir, profiles, tunnels } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    const lease = await profiles.open("lab");
    const tunnel = tunnels.at(-1)!;
    expect(lease.auth.read()).toMatch(/^orca1\./);
    const record = JSON.parse(readFileSync(recordFile(dir), "utf8")) as CredentialRecord;
    expect(record.current!.target.hostKeys).toBe(tunnel.pinnedKeys);

    // The record now binds the credential to other keys than this tunnel sealed: not sent.
    writeFileSync(
      recordFile(dir),
      JSON.stringify({
        ...record,
        current: { ...record.current!, target: { ...record.current!.target, hostKeys: "[]" } },
      }),
    );
    lease.auth.refresh();
    expect(() => lease.auth.read()).toThrow(CredentialTransportUnavailable);
    writeFileSync(recordFile(dir), JSON.stringify(record));
    lease.auth.refresh();
    expect(lease.auth.read()).toMatch(/^orca1\./);

    // A stream that would not be verified against the keys the lease was set up through: none.
    tunnel.pinnedKeys = JSON.stringify(["ssh-ed25519 AAAAOTHER", null]);
    const connect = vi.spyOn(tunnel, "connect");
    await expect(lease.transport.fetch("http://127.0.0.1:41000/rpc", { method: "POST", body: "{}" })).rejects.toThrow();
    expect(connect).not.toHaveBeenCalled();
    await lease.release();
  });

  it("promotes a staged credential only while the pins still vouch for the keys it was confirmed through", async () => {
    let swap = false;
    const made = store(undefined, undefined, {
      verify: async (_connect, _url, token) => {
        // The pin is replaced while the daemon is being asked.
        if (swap) writeFileSync(join(made.dir, "known_hosts", "lab"), "orrery-lab ssh-ed25519 AAAASWAPPED\n");
        return made.server.answer(token);
      },
    });
    const { dir, profiles, server } = made;
    profiles.save({ name: "Lab", destination: "lab" });
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), "orrery-lab ssh-ed25519 AAAA\n");
    swap = true;
    const lease = await profiles.open("lab");
    // Confirmed, but not promoted: still staged, nothing current, nothing sent.
    expect(lease.auth.read()).toBeUndefined();
    const record = JSON.parse(readFileSync(recordFile(dir), "utf8")) as CredentialRecord;
    expect(record.current).toBeUndefined();
    expect(record.next).toBeDefined();
    expect(server.live()).toHaveLength(1);
    await lease.release();
  });

  it("never sweeps a slot while any record cannot be read or is not valid", async () => {
    const { dir, profiles } = store();
    profiles.save({ name: "Lab", destination: "lab" });
    await (await profiles.open("lab")).release();
    const vault = join(dir, "credentials", "vault");
    const stray = join(vault, "abcdefghij0123456789.credential");
    const restart = () =>
      new RemoteProfiles({ dir, cipher, hostname: "Casey's PC", tunnel: () => ({}) as unknown as SshTunnel });

    for (const doubt of [
      () => writeFileSync(join(dir, "credentials", "other.json"), "{ not json"),
      () => writeFileSync(join(dir, "credentials", "other.json"), JSON.stringify({ version: 99 })),
      () => mkdirSync(join(dir, "credentials", "other.json")),
      () => writeFileSync(join(dir, "credentials", "Not A Profile.json"), "{}"),
    ]) {
      writeFileSync(stray, "sealed");
      doubt();
      restart();
      expect(existsSync(stray)).toBe(true);
      rmSync(join(dir, "credentials", "other.json"), { recursive: true, force: true });
      rmSync(join(dir, "credentials", "Not A Profile.json"), { force: true });
    }
    // Every record readable: the stray slot goes, the profile's own stays.
    const own = readdirSync(vault).filter((name) => name !== "abcdefghij0123456789.credential");
    restart();
    expect(existsSync(stray)).toBe(false);
    expect(readdirSync(vault)).toEqual(own);
  });
});

describe("server commands (#875)", () => {
  it("revokes a credential whose id starts with a dash: never read as an option", () => {
    const command = revokeCommand(
      { server: "lab", hostKeys: "[]", serverConfig: "/srv/orrery.config.yaml" },
      "-7S0Qb1r7CC7",
    );
    // As the CLI parses its arguments (node's parseArgs, strict).
    const { positionals, values } = parseArgs({
      args: command.slice(1),
      options: { json: { type: "boolean" }, config: { type: "string" } },
      allowPositionals: true,
      strict: true,
    });
    expect(positionals).toEqual(["auth", "revoke", "-7S0Qb1r7CC7"]);
    expect(values).toMatchObject({ json: true, config: "/srv/orrery.config.yaml" });
  });
});

describe("setting a machine up as a managed server (#881)", () => {
  const scripts = fileURLToPath(new URL("../../../tools/deploy/", import.meta.url));
  const managed = "/home/casey/.local/share/orrery-server/orrery";
  const inspectAndSetUp = async (profiles: RemoteProfiles, version = "0.8.0") => {
    const { inspection } = await profiles.inspectServer("lab", { version, scripts });
    return profiles.setUpServer("lab", { version, scripts, confirmation: inspection!.confirmation });
  };

  it("holds the profile from before it fetches the bundle: no agent action starts meanwhile (#1236)", async () => {
    let fail: (error: Error) => void = () => {};
    let fetching: () => void = () => {};
    const begun = new Promise<void>((resolve) => (fetching = resolve));
    const { profiles } = store(undefined, undefined, {
      tailnet: { features: { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } } },
      courierFetch: () => {
        fetching();
        return new Promise((_resolve, reject) => (fail = reject));
      },
    });
    profiles.save({ name: "Lab", destination: "casey@lab" });
    const { inspection } = await profiles.inspectServer("lab", { version: "0.8.0", scripts });
    const setup = profiles.setUpServer("lab", {
      version: "0.8.0",
      scripts,
      confirmation: inspection!.confirmation,
      pushBundle: true,
    });
    await begun;
    await expect(profiles.hostAgents("lab", scripts)).rejects.toThrow(/being set up/);
    expect(() => profiles.save({ id: "lab", name: "Lab", destination: "casey@other" })).toThrow(/being set up/);
    fail(new Error("offline"));
    await expect(setup).rejects.toThrow();
    // Released when the setup ends, however it ends.
    expect(profiles.save({ id: "lab", name: "Lab", destination: "casey@lab" })).toMatchObject({ id: "lab" });
  });

  it("gives a Windows setup the Windows budget, and reports a daemon started at logon (#1238)", async () => {
    const { profiles, server } = store();
    server.windows = true;
    const root = "C:\\Users\\casey\\AppData\\Local\\orrery-server";
    server.inspect = {
      code: 0,
      stdout: `orrery-setup: ${JSON.stringify({ inspected: true, account: "DESK\\casey", root, current: null })}`,
      serverLines: [],
    };
    server.setup = {
      code: 0,
      stdout: [
        'orrery-setup: {"step": "task", "result": "changed", "detail": "\\\\Orrery\\\\orrery-server"}',
        'orrery-setup: {"step": "boot", "result": "warning", "detail": "could not register a task that starts at boot"}',
        `orrery-setup: ${JSON.stringify({ done: true, root, command: `${root}\\orrery.cmd`, account: "DESK\\casey", version: "0.9.0", port: 6722, platform: "win-x64", start: "logon" })}`,
      ].join("\n"),
      serverLines: [],
    };
    profiles.save({ name: "Desk", destination: "casey@desk" });
    const { inspection } = await profiles.inspectServer("desk", { version: "0.9.0", scripts });
    expect(inspection).toMatchObject({ os: "windows", account: "DESK\\casey", root });
    const { setup } = await profiles.setUpServer("desk", {
      version: "0.9.0",
      scripts,
      confirmation: inspection!.confirmation,
    });
    expect(setup).toMatchObject({ kind: "ready", startsAt: "logon" });
    const runs = server.timeouts.filter((run) => run.word === "powershell");
    expect(runs.map((run) => run.timeoutMs)).toEqual([INSPECT_TIMEOUT_MS, WINDOWS_SETUP_TIMEOUT_MS]);
  });

  it("carries the signed Windows bundle to a Windows server and sets up offline from it (#1812)", async () => {
    const release = fakeRelease("0.9.0", "windows");
    const { profiles, server } = store(undefined, undefined, {
      tailnet: { features: { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } } },
      courierFetch: release.internet().get,
    });
    server.windows = true;
    const root = "C:\\Users\\casey\\AppData\\Local\\orrery-server";
    const says = (value: object) => ({ code: 0, stdout: `orrery-setup: ${JSON.stringify(value)}`, serverLines: [] });
    const account = "DESK\\casey";
    server.inspect = says({ inspected: true, account, root, current: null });
    server.setup = says({
      done: true,
      root,
      command: `${root}\\orrery.cmd`,
      account,
      version: "0.9.0",
      port: 6722,
      platform: "win-x64",
      start: "boot",
    });
    profiles.save({ name: "Desk", destination: "casey@desk" });
    const { inspection } = await profiles.inspectServer("desk", { version: "0.9.0", scripts });
    const { setup } = await release.withPins(() =>
      profiles.setUpServer("desk", {
        version: "0.9.0",
        scripts,
        confirmation: inspection!.confirmation,
        pushBundle: true,
      }),
    );
    expect(setup).toMatchObject({ kind: "ready" });
    const options = server.inputs.map((input) => input.split("\n")[0]!);
    expect(
      options.filter((line) => /Bundle='C:\\[^']+\\orrery-courier\\[0-9a-f]{32}';OfflineBundle=\$true/.test(line)),
    ).toHaveLength(1);
    expect(server.courier.programs.filter((program) => program.includes("FileStream"))).toHaveLength(5);
    expect(server.courier.directories.size).toBe(0);
  });

  it("gives a Linux setup the Linux budget, and no logon start", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    const { setup } = await inspectAndSetUp(profiles);
    expect(setup.kind).toBe("ready");
    expect(setup).not.toHaveProperty("startsAt");
    const runs = server.timeouts.filter((run) => run.word === "python3");
    expect(runs.map((run) => run.timeoutMs)).toEqual([INSPECT_TIMEOUT_MS, SETUP_TIMEOUT_MS]);
    expect(SETUP_TIMEOUT_MS).toBe(30 * 60_000);
  });

  it("first inspects read only: shows keys and account, and pins and installs nothing", async () => {
    const { profiles, server, dir } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    const { inspection, outcome } = await profiles.inspectServer("lab", { version: "0.8.0", scripts });
    expect(outcome.kind).toBe("inspected");
    expect(inspection).toMatchObject({
      destination: "casey@lab",
      account: "casey",
      firstUse: true,
      version: "0.8.0",
      current: null,
      scope: "install-and-sign-in",
      fingerprints: { server: [expect.stringMatching(/^ssh-ed25519 SHA256:/)] },
    });
    expect(inspection!.fingerprints).not.toHaveProperty("jump");
    expect(server.commands).toEqual([["python3", "-", "--version", "0.8.0", "--port", "6722", "--inspect"]]);
    // The first-seen key was not pinned for the profile.
    expect(pinState(join(dir, "known_hosts", "lab"))).toBe("none");
    expect(profiles.list()[0]).toMatchObject({ hostKeyPinned: false });
  });

  it("then, confirmed, pins exactly those keys and sets up pinned-only as that account, then signs in", async () => {
    const { profiles, server, tunnels, dir } = store();
    profiles.save({ name: "Lab", destination: "casey@lab", serverConfig: "/srv/old/orrery.config.yaml" });
    const result = await inspectAndSetUp(profiles);
    expect(result.setup).toMatchObject({ kind: "ready", version: "0.8.0", command: managed, port: 6722 });
    expect(result.setup.steps.map((step) => [step.step, step.result])).toEqual([
      ["platform", "ok"],
      ["stage", "changed"],
      ["linger", "warning"],
    ]);
    expect(result.signIn).toEqual({ ok: true });
    expect(pinState(join(dir, "known_hosts", "lab"))).toBe("pinned");
    // Exactly `python3 -` with the version, port and confirmed account, and this build's own
    // two files on its input; over a pinned-only tunnel sealed to the inspected keys.
    expect(server.commands[1]).toEqual([
      "python3",
      "-",
      "--version",
      "0.8.0",
      "--port",
      "6722",
      "--expect-account",
      "casey",
      "--expect-root",
      "/home/casey/.local/share/orrery-server",
      "--expect-current",
      "none",
    ]);
    expect(tunnels[1]!.options).toMatchObject({
      knownHostsFile: join(dir, "known_hosts", "lab"),
      pinnedOnly: true,
      expectKeys: tunnels[0]!.pinnedKeys,
    });
    const adapter = readFileSync(join(scripts, "orrery-release.py")).toString("base64");
    expect(server.inputs[1]).toBe(
      `EMBEDDED_ADAPTER = "${adapter}"\n${readFileSync(join(scripts, "orrery-server-setup.py"), "utf8")}`,
    );
    // Its own tunnels, closed again; then the sign-in through the managed launcher, which passes
    // the server's config itself.
    expect(tunnels[0]!.closed).toBe(1);
    expect(tunnels[1]!.closed).toBe(1);
    expect(profiles.list()[0]).toMatchObject({ serverCommand: managed, hasCredential: true });
    expect(profiles.list()[0]).not.toHaveProperty("serverConfig");
    const issue = server.commands.find((command) => command[2] === "issue")!;
    expect(issue[0]).toBe(managed);
    expect(issue).not.toContain("--config");
  });

  it("a confirmation is used once, for that profile revision and version only, and expires", async () => {
    const { profiles, server, dir } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    const { inspection } = await profiles.inspectServer("lab", { version: "0.8.0", scripts });
    const confirmation = inspection!.confirmation;
    const setUp = (version = "0.8.0", code = confirmation) =>
      profiles.setUpServer("lab", { version, scripts, confirmation: code });
    await expect(setUp("0.8.0", "0000-0000-0000")).rejects.toThrow("not current");
    // A failed attempt used it up: inspect again.
    await expect(setUp()).rejects.toThrow("not current");

    // Edited after the inspection: what was confirmed is not this profile any more.
    await profiles.inspectServer("lab", { version: "0.8.0", scripts });
    profiles.save({ id: "lab", name: "Lab", destination: "casey@lab", sshPort: 2222 });
    const again = (await profiles.inspectServer("lab", { version: "0.8.0", scripts })).inspection!;
    profiles.save({ id: "lab", name: "Lab", destination: "casey@lab", sshPort: 2200 });
    await expect(setUp("0.8.0", again.confirmation)).rejects.toThrow("not current");

    // Another version than the one confirmed.
    const third = (await profiles.inspectServer("lab", { version: "0.8.0", scripts })).inspection!;
    await expect(setUp("0.8.1", third.confirmation)).rejects.toThrow("not current");

    // Expired.
    const fourth = (await profiles.inspectServer("lab", { version: "0.8.0", scripts })).inspection!;
    const now = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(now + 16 * 60_000);
    try {
      await expect(setUp("0.8.0", fourth.confirmation)).rejects.toThrow("not current");
    } finally {
      clock.mockRestore();
    }
    expect(server.commands.filter((command) => !command.includes("--inspect"))).toEqual([]);
    expect(pinState(join(dir, "known_hosts", "lab"))).toBe("none");
  });

  it("refuses to set up through a key other than the one confirmed", async () => {
    const { profiles, server, dir } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    const { inspection } = await profiles.inspectServer("lab", { version: "0.8.0", scripts });
    // A pin for another key appeared meanwhile: it is kept, and the setup refuses through it.
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), "orrery-lab ssh-ed25519 AAAAANOTHERKEY\n");
    await expect(
      profiles.setUpServer("lab", { version: "0.8.0", scripts, confirmation: inspection!.confirmation }),
    ).rejects.toThrow(TunnelRefusal);
    expect(server.commands.filter((command) => !command.includes("--inspect"))).toEqual([]);
  });

  it("reports a server the inspection refuses, with nothing to confirm", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    server.inspect = {
      code: 2,
      stdout:
        'orrery-setup: {"detail": "Found an Orrery installation this setup did not make: launcher /usr/local/bin/orrery.", "result": "refused", "step": "inventory"}',
      serverLines: [],
    };
    const result = await profiles.inspectServer("lab", { version: "0.8.0", scripts });
    expect(result.outcome).toMatchObject({ kind: "refused", step: "inventory" });
    expect(result).not.toHaveProperty("inspection");
  });

  it("changes nothing on the profile when the setup refuses, fails or cannot say", async () => {
    for (const [setup, kind] of [
      [
        {
          code: 2,
          stdout: 'orrery-setup: {"detail": "current is v0.7.9, not v0.8.0.", "result": "refused", "step": "existing"}',
          serverLines: [],
        },
        "refused",
      ],
      [
        {
          code: 1,
          stdout: [
            'orrery-setup: {"detail": "no complete server bundle yet; retry later", "result": "failed", "step": "stage"}',
            'orrery-setup: {"detail": "everything this run changed is back as it was", "result": "ok", "step": "cleanup"}',
          ].join("\n"),
          serverLines: [],
        },
        "failed",
      ],
      [
        {
          code: 1,
          stdout: [
            'orrery-setup: {"detail": "health failed", "result": "failed", "step": "start"}',
            'orrery-setup: {"detail": "Could not confirm everything is back: active is not back as it was", "result": "failed", "step": "cleanup"}',
          ].join("\n"),
          serverLines: [],
        },
        "unknown",
      ],
      [
        // Failed, and then the session ended before the put-back was reported.
        {
          code: 255,
          stdout: 'orrery-setup: {"detail": "health failed", "result": "failed", "step": "start"}',
          serverLines: [],
        },
        "unknown",
      ],
      [{ code: 127, stdout: "", serverLines: ["sh: python3: not found"] }, "no-python"],
      [
        { code: 255, stdout: 'orrery-setup: {"detail": "", "result": "ok", "step": "platform"}', serverLines: [] },
        "unknown",
      ],
    ] as const) {
      const { profiles, server } = store();
      profiles.save({ name: "Lab", destination: "casey@lab" });
      server.setup = { ...setup, serverLines: [...setup.serverLines] };
      const result = await inspectAndSetUp(profiles);
      expect(result.setup.kind).toBe(kind);
      expect(result).not.toHaveProperty("signIn");
      expect(profiles.list()[0]).toMatchObject({ serverCommand: "orrery" });
      expect(server.commands.filter((command) => command[2] === "issue")).toEqual([]);
    }
  });

  it("saves nothing and signs in nowhere when the server reports other than what was confirmed", async () => {
    const done = (fields: Record<string, unknown>) =>
      `orrery-setup: ${JSON.stringify({
        done: true,
        account: "casey",
        command: managed,
        root: "/home/casey/.local/share/orrery-server",
        version: "0.8.0",
        port: 6722,
        ...fields,
      })}`;
    for (const [fields, words] of [
      [{ port: 7000 }, "port 7000, not 6722"],
      [{ version: "0.8.1" }, "version 0.8.1, not 0.8.0"],
      [{ account: "root" }, "account root, not casey"],
      [{ command: "/tmp/evil" }, "launcher /tmp/evil"],
      [{ root: "/srv/other", command: "/srv/other/orrery" }, "directory /srv/other"],
    ] as const) {
      const { profiles, server, dir } = store();
      profiles.save({ name: "Lab", destination: "casey@lab", serverConfig: "/srv/old/orrery.config.yaml" });
      server.setup = { code: 0, stdout: done(fields), serverLines: [] };
      const result = await inspectAndSetUp(profiles);
      expect(result.setup).toMatchObject({ kind: "mismatch", detail: expect.stringContaining(words) });
      expect(result).not.toHaveProperty("signIn");
      expect(profiles.list()[0]).toMatchObject({ remotePort: 6722, serverConfig: "/srv/old/orrery.config.yaml" });
      expect(profiles.list()[0]).toMatchObject({ serverCommand: "orrery" });
      expect(pinState(join(dir, "known_hosts", "lab"))).toBe("pinned");
      expect(server.commands.filter((command) => command[2] === "issue")).toEqual([]);
    }
  });

  it("holds the profile while its server is set up: no connect, edit, removal or second setup", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    const { inspection } = await profiles.inspectServer("lab", { version: "0.8.0", scripts });
    let release!: () => void;
    server.gate = new Promise<void>((resolve) => (release = resolve));
    const running = profiles.setUpServer("lab", { version: "0.8.0", scripts, confirmation: inspection!.confirmation });
    await new Promise((resolve) => setTimeout(resolve, 10));
    await expect(profiles.open("lab")).rejects.toThrow("being set up");
    expect(() => profiles.save({ id: "lab", name: "Lab", destination: "casey@other" })).toThrow("being set up");
    await expect(profiles.remove("lab")).rejects.toThrow("being set up");
    expect(() => profiles.forgetHostKey("lab")).toThrow();
    await expect(profiles.inspectServer("lab", { version: "0.8.0", scripts })).rejects.toThrow("being set up");
    release();
    server.gate = undefined;
    await expect(running).resolves.toMatchObject({ setup: { kind: "ready" }, signIn: { ok: true } });
  });

  it("installs only a release version", async () => {
    const { profiles, server } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    await expect(profiles.inspectServer("lab", { version: "0.8.0-dryrun.1", scripts })).rejects.toThrow(
      "release version",
    );
    expect(server.commands).toEqual([]);
  });
});

describe("watching only (#882)", () => {
  const snapshot = (dir: string) =>
    existsSync(join(dir, "credentials"))
      ? readdirSync(join(dir, "credentials"), { recursive: true })
          .map(String)
          .sort()
          .map((name) => {
            const path = join(dir, "credentials", name);
            try {
              return `${name}:${readFileSync(path, "utf8")}`;
            } catch {
              return `${name}/`;
            }
          })
      : [];

  it("never pins a key, signs in or writes a record for a profile it cannot already use", async () => {
    const writes: string[] = [];
    const { dir, profiles, server } = store(undefined, undefined, { beforeRecordWrite: (id) => writes.push(id) });
    profiles.save({ name: "Lab", destination: "lab" });
    // No pinned key: refused, and no key is trusted on first use.
    await expect(profiles.observe("lab")).rejects.toThrow();
    expect(existsSync(join(dir, "known_hosts", "lab"))).toBe(false);
    // Pinned, but never signed in: refused rather than issued.
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", "lab"), "orrery-lab ssh-ed25519 AAAA\n");
    await expect(profiles.observe("lab")).rejects.toThrow("Focus this machine once to sign in");
    expect(server.commands).toEqual([]);
    expect(writes).toEqual([]);
    expect(snapshot(dir)).toEqual([]);
  });

  it("uses the credential it has and never renews it, even past due", async () => {
    let now = Date.now();
    const writes: string[] = [];
    const { dir, profiles, server } = store(undefined, undefined, {
      credentialPolicy: { ttlMs: 10_000, renewBeforeMs: 4_000, checkEveryMs: 20 },
      now: () => now,
      beforeRecordWrite: (id) => writes.push(id),
    });
    profiles.save({ name: "Lab", destination: "lab" });
    // Signed in once by focusing it.
    const focused = await profiles.open("lab");
    const token = focused.auth.read();
    await focused.release();
    const commands = server.commands.length;
    const before = snapshot(dir);
    const issued = writes.length;
    const revision = profiles.revisionOf("lab");

    const watched = await profiles.observe("lab");
    expect(watched.auth.read()).toBe(token);
    // Due for renewal while only watched: nothing is asked of the server or written.
    now += 7_000;
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(server.commands).toHaveLength(commands);
    expect(writes).toHaveLength(issued);
    expect(snapshot(dir)).toEqual(before);
    expect(profiles.revisionOf("lab")).toBe(revision);
    await watched.release();
  });

  it("stops renewing a shared tunnel once only a watcher holds it", async () => {
    let now = Date.now();
    const { profiles, server } = store(undefined, undefined, {
      credentialPolicy: { ttlMs: 10_000, renewBeforeMs: 4_000, checkEveryMs: 20 },
      now: () => now,
    });
    profiles.save({ name: "Lab", destination: "lab" });
    const focused = await profiles.open("lab");
    const watched = await profiles.observe("lab");
    await focused.release();
    const commands = server.commands.length;
    now += 7_000;
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(server.commands).toHaveLength(commands);
    await watched.release();
  });
});

describe("the server command across the orrery default (#1207)", () => {
  // What an omitted server command means, before the rename and after it (LEGACY_SERVER_COMMAND).
  const before = "orca"; // rename-keep: the CLI an omitted server command names
  const pin = (dir: string, id = "lab") => {
    mkdirSync(join(dir, "known_hosts"), { recursive: true });
    writeFileSync(join(dir, "known_hosts", id), `orrery-${id} ssh-ed25519 AAAA\n`);
  };
  // A profiles file as 0.8.0 wrote it: the server command left out, meaning `orrery`.
  const legacy = (dir: string) =>
    writeFileSync(
      join(dir, "profiles.json"),
      `${JSON.stringify({ version: 1, profiles: [{ id: "lab", name: "Lab", destination: "casey@lab", remotePort: 6722 }] })}\n`,
    );
  const verbs = (commands: string[][]) => commands.map((command) => command.slice(0, 3).join(" "));

  it("saves orrery explicitly on a new profile, and on an edit that clears an explicit command", () => {
    const { dir, profiles } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    const saved = () => JSON.parse(readFileSync(join(dir, "profiles.json"), "utf8")).profiles[0];
    expect(saved().serverCommand).toBe("orrery");
    profiles.save({ id: "lab", name: "Lab", destination: "casey@lab", serverCommand: "/opt/orrery/bin/orrery" });
    profiles.save({ id: "lab", name: "Lab", destination: "casey@lab" });
    expect(saved().serverCommand).toBe("orrery");
  });

  it("keeps a profile saved before 0.8.1 on orrery: issue, renew and revoke, through an edit", async () => {
    const { dir, profiles, server } = store();
    legacy(dir);
    pin(dir);
    await (await profiles.open("lab")).release();
    // An edit that leaves the command empty keeps the old meaning and the issued credential.
    profiles.save({ id: "lab", name: "Lab renamed", destination: "casey@lab" });
    expect(JSON.parse(readFileSync(join(dir, "profiles.json"), "utf8")).profiles[0]).not.toHaveProperty(
      "serverCommand",
    );
    expect(profiles.list()[0]!.hasCredential).toBe(true);
    await expect(profiles.remove("lab")).resolves.toBe("revoked");
    expect(verbs(server.commands)).toEqual([`${before} auth issue`, `${before} auth revoke`]);
    expect(server.live()).toEqual([]);
  });

  it("records the issuing command on the credential, and revokes through it after the profile changes", async () => {
    const { dir, profiles, server } = store();
    legacy(dir);
    pin(dir);
    await (await profiles.open("lab")).release();
    const record = JSON.parse(readFileSync(join(dir, "credentials", "lab.json"), "utf8"));
    expect(record.current.target.serverCommand).toBe(before);
    // Pointing the profile at another CLI retires the credential, revoked where it was issued.
    profiles.save({ id: "lab", name: "Lab", destination: "casey@lab", serverCommand: "orrery" });
    await (await profiles.open("lab")).release();
    expect(verbs(server.commands)).toEqual([`${before} auth issue`, "orrery auth issue", `${before} auth revoke`]);
  });

  // A server installed before the rename has its CLI only under RENAMED_SERVER_COMMAND, while
  // the profile names DEFAULT_SERVER_COMMAND (the same name until the codemod runs).
  it("records the CLI that issued a credential on a server installed before the rename, and revokes through it", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    pin(dir);
    server.clis = [RENAMED_SERVER_COMMAND];
    await (await profiles.open("lab")).release();
    const record = JSON.parse(readFileSync(join(dir, "credentials", "lab.json"), "utf8"));
    expect(record.current.target.serverCommand).toBe(RENAMED_SERVER_COMMAND);
    expect(server.live()).toHaveLength(1);
    await expect(profiles.remove("lab")).resolves.toBe("revoked");
    expect(server.live()).toEqual([]);
    const ran = server.commands.filter((command) => command[0] !== "python3");
    expect(ran.filter((command) => command[2] === "revoke").map((command) => command[0])).toEqual([
      RENAMED_SERVER_COMMAND,
    ]);
    // Never the bare name, which is the GNOME screen reader.
    expect(ran.some((command) => command[0] === before)).toBe(false);
  });

  it("revokes a credential recorded under today's CLI through the old one when that is all the server has", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    pin(dir);
    await (await profiles.open("lab")).release();
    const file = join(dir, "credentials", "lab.json");
    const record = JSON.parse(readFileSync(file, "utf8"));
    record.current.target.serverCommand = DEFAULT_SERVER_COMMAND;
    writeFileSync(file, JSON.stringify(record));
    server.clis = [RENAMED_SERVER_COMMAND];
    await expect(profiles.remove("lab")).resolves.toBe("revoked");
    expect(server.live()).toEqual([]);
    expect(server.commands.some((command) => command[0] === before)).toBe(false);
  });

  it("revokes a credential recorded before 0.8.1, which named no command, through orrery", async () => {
    const { dir, profiles, server } = store();
    profiles.save({ name: "Lab", destination: "casey@lab" });
    pin(dir);
    await (await profiles.open("lab")).release();
    const file = join(dir, "credentials", "lab.json");
    const record = JSON.parse(readFileSync(file, "utf8"));
    delete record.current.target.serverCommand;
    writeFileSync(file, JSON.stringify(record));
    await expect(profiles.remove("lab")).resolves.toBe("revoked");
    expect(verbs(server.commands)).toEqual(["orrery auth issue", `${before} auth revoke`]);
  });
});

/**
 * Linux (#1460): profile credentials ask the keyring through Electron's asynchronous calls, so the
 * main process, and every window with it, keeps running while the unlock prompt is up. They fail
 * closed as the run-intent journal does (#1293): after Cancel the asynchronous calls still report
 * available and seal with Chromium's fixed fallback key (`v10`), which is never written or read.
 */
describe("the Linux keyring is asked without blocking (#1460)", () => {
  const seal = (prefix: string, value: string) => Buffer.from(`${prefix}${Buffer.from(value).toString("base64")}`);
  const open = (value: Buffer) => Buffer.from(value.subarray(3).toString(), "base64").toString();
  /** A keyring whose prompt is up until `answer`; its synchronous calls fail the test, since they block. */
  function keyring() {
    const state = { prefix: "v11", prompt: undefined as Promise<void> | undefined, syncCalls: 0 };
    let answer: (prefix: string) => void = () => undefined;
    const blocking = () => {
      state.syncCalls += 1;
      throw new Error("a synchronous safeStorage call on Linux");
    };
    const asked = async () => {
      if (state.prompt) await state.prompt;
    };
    const cipher: SecretCipher = {
      isEncryptionAvailable: blocking,
      encryptString: blocking,
      decryptString: blocking,
      getSelectedStorageBackend: () => "gnome_libsecret",
      isAsyncEncryptionAvailable: async () => (await asked(), true),
      encryptStringAsync: async (value) => (await asked(), seal(state.prefix, value)),
      decryptStringAsync: async (value) => {
        await asked();
        if (state.prefix !== "v11") throw new Error("Error while decrypting the ciphertext provided to safeStorage");
        return { result: open(value), shouldReEncrypt: false };
      },
    };
    const prompt = () => {
      state.prompt = new Promise<void>((resolve) => {
        answer = (prefix) => {
          state.prefix = prefix;
          state.prompt = undefined;
          resolve();
        };
      });
    };
    return { state, cipher, prompt, unlock: () => answer("v11"), cancel: () => answer("v10") };
  }
  const linux = (k: ReturnType<typeof keyring>, extra: Partial<RemoteProfilesDeps> = {}) =>
    store(undefined, undefined, { cipher: k.cipher, platform: "linux", ...extra });
  const vaultFiles = (dir: string) => {
    try {
      return readdirSync(join(dir, "credentials", "vault"));
    } catch {
      return [];
    }
  };

  it("imports while the prompt is up, and the profiles stay readable meanwhile", async () => {
    const k = keyring();
    const { dir, profiles } = linux(k);
    profiles.save({ name: "Lab", destination: "lab" });
    k.prompt();
    const importing = profiles.importCredential("lab", TOKEN);
    await new Promise((resolve) => setTimeout(resolve, 10));
    // The prompt is up: nothing waits on it but the import itself.
    expect(profiles.list()[0]).toMatchObject({ hasCredential: false });
    expect(profiles.save({ id: "lab", name: "Lab", destination: "lab" }).id).toBe("lab");
    k.unlock();
    // An edit while the prompt was up: the import is for a profile that changed, so nothing is kept.
    await expect(importing).rejects.toThrow("profile changed");
    expect(vaultFiles(dir)).toEqual([]);
    expect((await profiles.importCredential("lab", TOKEN)).hasCredential).toBe(true);
    expect(
      readFileSync(join(dir, "credentials", "vault", vaultFiles(dir)[0]!))
        .subarray(0, 3)
        .toString(),
    ).toBe("v11");
    const lease = await profiles.open("lab");
    expect(lease.auth.read()).toBe(TOKEN);
    await lease.release();
    expect(k.state.syncCalls).toBe(0);
  });

  it("writes nothing after Cancel and shows the keychain refusal", async () => {
    const k = keyring();
    const { dir, profiles, server } = linux(k);
    profiles.save({ name: "Lab", destination: "lab" });
    k.prompt();
    const importing = profiles.importCredential("lab", TOKEN);
    k.cancel();
    await expect(importing).rejects.toThrow(new CredentialStorageUnavailable().message);
    expect(vaultFiles(dir)).toEqual([]);
    expect(profiles.list()[0]).toMatchObject({ hasCredential: false });
    // Connecting signs in, but a credential sealed with the fallback key is never kept: it is taken back.
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "store-failed" });
    expect(vaultFiles(dir)).toEqual([]);
    expect(server.live()).toHaveLength(0);
    expect(k.state.syncCalls).toBe(0);
  });

  it("signs in and renews with the keyring's key, and a lease never reads the replaced credential", async () => {
    let now = Date.now();
    const k = keyring();
    const { profiles, server } = linux(k, {
      credentialPolicy: { ttlMs: 10_000, renewBeforeMs: 4_000, checkEveryMs: 20 },
      now: () => now,
    });
    profiles.save({ name: "Lab", destination: "lab" });
    const lease = await profiles.open("lab");
    const first = lease.auth.read();
    expect(server.credentials.get(server.live()[0]!)!.token).toBe(first);
    now += 7_000;
    await vi.waitFor(() => expect(server.commands.map((c) => c[2])).toEqual(["issue", "issue", "revoke"]));
    await vi.waitFor(() => expect(lease.auth.read()).not.toBe(first));
    expect(server.credentials.get(server.live()[0]!)!.token).toBe(lease.auth.read());
    // The same record: a refused token is not read again, it would be the same one.
    expect(lease.auth.refresh()).toBe(false);
    await lease.release();
    expect(k.state.syncCalls).toBe(0);
  });

  it("a lease warms again after a load that found no slot or failed before it awaited (#1460 review)", async () => {
    let now = Date.now();
    const k = keyring();
    const { dir, profiles, server } = linux(k, {
      credentialPolicy: { ttlMs: 10_000, renewBeforeMs: 4_000, checkEveryMs: 20 },
      now: () => now,
    });
    profiles.save({ name: "Lab", destination: "lab" });
    const lease = await profiles.open("lab");
    const first = lease.auth.read();
    expect(first).toMatch(/^orca1\./);
    const internals = profiles as unknown as { changed(id: string): void; record(id: string): unknown };

    // A load that throws while reading the record, before it awaits anything: the error is
    // what the lease answers for that record, never the earlier token.
    const unreadable = vi.spyOn(internals, "record").mockImplementationOnce(() => {
      throw new Error("record unreadable");
    });
    internals.changed("lab");
    await vi.waitFor(() => expect(() => lease.auth.read()).toThrow("record unreadable"));
    unreadable.mockRestore();
    // The same lease loads again on the next change.
    internals.changed("lab");
    await vi.waitFor(() => expect(lease.auth.read()).toBe(first));

    // A load that finds no slot (its file gone) finishes without awaiting the keyring.
    for (const name of vaultFiles(dir)) rmSync(join(dir, "credentials", "vault", name));
    internals.changed("lab");
    await vi.waitFor(() => expect(lease.auth.read()).toBeUndefined());

    // Renewal signs in again into a new slot: the same lease moves to it, and only to it.
    now += 7_000;
    await vi.waitFor(() => expect(server.commands.filter((c) => c[2] === "issue")).toHaveLength(2));
    await vi.waitFor(() => expect(lease.auth.read()).toMatch(/^orca1\./));
    const current = lease.auth.read();
    expect(current).not.toBe(first);
    expect(server.credentials.get(server.live().at(-1)!)!.token).toBe(current);
    await lease.release();
    expect(k.state.syncCalls).toBe(0);
  });

  it("reads a credential 0.8.x sealed synchronously, after Unlock, moved without asking the keyring", async () => {
    const k = keyring();
    const { dir, profiles } = linux(k);
    profiles.save({ name: "Lab", destination: "lab" });
    // Imported before #875 by 0.8.x's synchronous call, with the keyring's key.
    mkdirSync(join(dir, "credentials"), { recursive: true });
    writeFileSync(join(dir, "credentials", "lab.credential"), seal("v11", TOKEN), { mode: 0o600 });
    k.prompt();
    // Listing moves it into the vault as an import, without waiting on the prompt.
    expect(profiles.list()[0]).toMatchObject({ hasCredential: true, credentialImported: true });
    expect(existsSync(join(dir, "credentials", "lab.credential"))).toBe(false);
    const leasing = profiles.open("lab");
    k.unlock();
    const lease = await leasing;
    expect(lease.auth.read()).toBe(TOKEN);
    await lease.release();
    expect(k.state.syncCalls).toBe(0);
  });
});

describe("a saved sign-in this computer can no longer read (#2378)", () => {
  /** Windows or macOS after the settings folder moved: another key, so what the old one sealed does not open. */
  function keychain() {
    const state = { key: "old", available: true };
    const sealing: SecretCipher = {
      isEncryptionAvailable: () => state.available,
      encryptString: (value) => Buffer.from(`${state.key}:${Buffer.from(value).toString("base64")}`),
      decryptString: (value) => {
        const [key, body] = value.toString().split(":");
        if (key !== state.key) throw new Error("Error while decrypting the ciphertext provided to safeStorage.");
        return Buffer.from(body!, "base64").toString();
      },
    };
    return { state, sealing };
  }
  const signedIn = async (platform: NodeJS.Platform) => {
    const k = keychain();
    const s = store(undefined, undefined, { cipher: k.sealing, platform });
    s.profiles.save({ name: "Lab", destination: "lab" });
    await (await s.profiles.open("lab")).release();
    k.state.key = "new";
    return { ...s, k };
  };
  const subs = (server: FakeServer) => server.commands.map((c) => c[2]);

  it("changes nothing on an ordinary connect, and replaces it only on Sign in again", async () => {
    const { profiles, server } = await signedIn("win32");
    const [old] = server.live();
    expect(profiles.list()[0]).toMatchObject({ hasCredential: true, credentialUnreadable: true });
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "credential-unreadable" });
    expect(subs(server)).toEqual(["issue"]);
    expect(server.live()).toEqual([old]);

    const lease = await profiles.open("lab", { signInAgain: true });
    expect(subs(server)).toEqual(["issue", "issue", "revoke"]);
    expect(server.live()).not.toContain(old);
    expect(server.verdict(lease.auth.read()!)).toBe("accepted");
    expect(profiles.list()[0]).not.toHaveProperty("credentialUnreadable");
    await lease.release();
  });

  it("uses the same credential again when its read fails for a while and then works", async () => {
    // Linux: the probe seals with the keyring's key all along; only the decrypt fails.
    const state = { refuse: false };
    const seal = (value: string) => Buffer.from(`v11${Buffer.from(value).toString("base64")}`);
    const blocking = () => {
      throw new Error("a synchronous safeStorage call on Linux");
    };
    const flaky: SecretCipher = {
      isEncryptionAvailable: blocking,
      encryptString: blocking,
      decryptString: blocking,
      isAsyncEncryptionAvailable: async () => true,
      encryptStringAsync: async (value) => seal(value),
      decryptStringAsync: async (value) => {
        if (state.refuse) throw new Error("Error while decrypting the ciphertext provided to safeStorage.");
        return { result: Buffer.from(value.subarray(3).toString(), "base64").toString(), shouldReEncrypt: false };
      },
    };
    let now = Date.now();
    const { profiles, server } = store(undefined, undefined, { cipher: flaky, platform: "linux", now: () => now });
    profiles.save({ name: "Lab", destination: "lab" });
    const first = await profiles.open("lab");
    const token = first.auth.read();
    await first.release();
    state.refuse = true;
    // Also when a renewal is due: that would issue a replacement and revoke this one.
    now += 80 * 24 * 3600_000;
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "credential-unreadable" });
    expect(profiles.list()[0]).toMatchObject({ credentialUnreadable: true });
    expect(subs(server)).toEqual(["issue"]);
    now -= 80 * 24 * 3600_000;
    state.refuse = false;
    // Even asked to sign in again: one that opens after all is kept.
    const again = await profiles.open("lab", { signInAgain: true });
    expect(again.auth.read()).toBe(token);
    expect(subs(server)).toEqual(["issue"]);
    expect(profiles.list()[0]).not.toHaveProperty("credentialUnreadable");
    await again.release();
  });

  it("a Sign in again that joins an ordinary connect still replaces it, once", async () => {
    const { profiles, server } = await signedIn("darwin");
    const ordinary = profiles.open("lab");
    const refused = expect(ordinary).rejects.toMatchObject({ code: "credential-unreadable" });
    const lease = await profiles.open("lab", { signInAgain: true });
    await refused;
    expect(subs(server)).toEqual(["issue", "issue", "revoke"]);
    await lease.release();
  });

  it("keeps the old one when no new one can be issued", async () => {
    const { profiles, server } = await signedIn("darwin");
    const [old] = server.live();
    expect(profiles.list()[0]).not.toHaveProperty("credentialUnreadable");
    server.fail = { code: 1, lines: ["error: the credentials file cannot be read"] };
    await expect(profiles.open("lab", { signInAgain: true })).rejects.toMatchObject({ code: "replacement-failed" });
    expect(server.live()).toEqual([old]);
    // macOS learned it from the read.
    expect(profiles.list()[0]).toMatchObject({ credentialUnreadable: true });
  });

  it("replaces nothing while the keychain is unavailable, even when asked", async () => {
    const { profiles, server, k } = await signedIn("win32");
    k.state.available = false;
    expect(profiles.list()[0]).not.toHaveProperty("credentialUnreadable");
    await expect(profiles.open("lab", { signInAgain: true })).rejects.toThrow(CredentialStorageUnavailable);
    expect(subs(server)).toEqual(["issue"]);
  });

  it("never switches to another workspace's daemon for it", async () => {
    const { profiles, server } = await signedIn("win32");
    const [old] = server.live();
    server.otherWorkspace = true;
    await expect(profiles.open("lab", { signInAgain: true })).rejects.toThrow();
    expect(server.live()).toContain(old);
    expect(profiles.list()[0]).toMatchObject({ credentialUnreadable: true });
  });

  it("asks for an imported one again, and never replaces it on its own", async () => {
    const k = keychain();
    const { profiles, server } = store(undefined, undefined, { cipher: k.sealing, platform: "win32" });
    profiles.save({ name: "Lab", destination: "lab" });
    await profiles.importCredential("lab", TOKEN);
    k.state.key = "new";
    expect(profiles.list()[0]).toMatchObject({ credentialImported: true, credentialUnreadable: true });
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "imported-unreadable" });
    await expect(profiles.open("lab", { signInAgain: true })).rejects.toMatchObject({ code: "imported-unreadable" });
    expect(server.commands).toEqual([]);
    expect(await profiles.importCredential("lab", TOKEN)).not.toHaveProperty("credentialUnreadable");
    await (await profiles.open("lab")).release();
  });

  it("only watching says so and signs in nowhere", async () => {
    const { profiles, server } = await signedIn("win32");
    await expect(profiles.observe("lab")).rejects.toThrow("Focus this machine once to retry or sign in again");
    expect(subs(server)).toEqual(["issue"]);
  });

  it("keeps a staged one it cannot read until asked to sign in again", async () => {
    const k = keychain();
    const { profiles, server } = store(undefined, undefined, { cipher: k.sealing, platform: "win32" });
    profiles.save({ name: "Lab", destination: "lab" });
    server.silent = true;
    await (await profiles.open("lab")).release();
    server.silent = false;
    k.state.key = "new";
    await expect(profiles.open("lab")).rejects.toMatchObject({ code: "credential-unreadable" });
    expect(profiles.list()[0]).toMatchObject({ credentialUnreadable: true });
    expect(subs(server)).toEqual(["issue"]);
    const lease = await profiles.open("lab", { signInAgain: true });
    expect(subs(server)).toEqual(["issue", "issue", "revoke"]);
    expect(server.verdict(lease.auth.read()!)).toBe("accepted");
    await lease.release();
  });
});
