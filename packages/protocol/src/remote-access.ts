/**
 * Node-only remote access to a daemon over SSH (#874). Never exported from the renderer
 * protocol barrel: it spawns `ssh` and touches the file system.
 *
 * Shared by the desktop app's main process and, later, by the daemon itself (#883 delegates
 * steps to another daemon over the same transport), so it depends on nothing but Node and
 * Zod and takes every platform facility (the cipher, the ssh binary, spawn) as an argument.
 *
 * Three parts:
 *
 * - **Connection profiles**: the nonsecret description of a remote daemon as typed fields
 *   only (`user@host`, ssh port, key file, one jump host, the daemon's port on the remote
 *   loopback). No free-form ssh options, and no ssh config file is read.
 * - **`SshTunnel`**: one `ssh -F none -W 127.0.0.1:<daemon port>` per connection, so every
 *   connection that carries a credential is its own authenticated ssh channel (behind a
 *   jump host, through a persistent app-owned ssh to it), with each server's host key pinned
 *   in an app-owned known-hosts file on first connect and that pin as the only trust source,
 *   and distinct refusals for the ways it fails.
 * - **`CredentialSlots`**: one encrypted credential per profile. The cipher is the caller's
 *   (Electron `safeStorage` in the app); there is no plaintext fallback.
 */
import { spawn, type ChildProcess } from "node:child_process";
import {
  createReadStream,
  closeSync,
  existsSync,
  fsyncSync,
  mkdirSync,
  openSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { createServer, type Server, type Socket } from "node:net";
import { Duplex, type Readable, type Writable } from "node:stream";
import { dirname, join } from "node:path";
import { randomBytes } from "node:crypto";
import { z } from "zod";

/** The daemon's default port (`orrery serve`). */
export const DEFAULT_REMOTE_DAEMON_PORT = 6722;

/**
 * The server command the app gives a profile it creates without one (#1207): the CLI desktop
 * installs put on PATH, which the CLI package also installs. Saved explicitly, so the profile
 * means the same thing to every version that reads it, an older one included.
 */
export const DEFAULT_SERVER_COMMAND = "orrery";

/**
 * What an omitted server command has always meant, and still means wherever one is omitted: a
 * profile or credential saved before 0.8.1, or a workspace config's `remotes[]` entry. Those
 * were set up against a server whose CLI answers to `orca`, and that server need not have been rename-keep: the legacy command
 * upgraded with the desktop. Nothing ever falls back from one name to the other: on Ubuntu
 * Desktop, `orca` is the GNOME screen reader (/usr/bin/orca). rename-keep: the screen reader
 */
export const LEGACY_SERVER_COMMAND = "orca"; // rename-keep: what an omitted server command meant before the rename, and still means

const PROFILE_ID = /^[a-z0-9][a-z0-9-]{0,62}$/;
const USER = "[A-Za-z0-9._][A-Za-z0-9._-]{0,63}";
const HOST = "(?:[A-Za-z0-9][A-Za-z0-9._-]{0,252}|\\[[0-9A-Fa-f:.]+\\])";
/** `[user@]host`: no option-looking leading dash, no whitespace, nothing a shell would read. */
const DESTINATION = new RegExp(`^(?:${USER}@)?${HOST}$`);
/** An absolute key path, as ssh's `-i` takes it. No `~` (Orrery does not expand it), no quotes or newlines. */
const KEY_PATH = /^(?:\/|[A-Za-z]:[\\/])[^"\r\n\0]{1,1023}$/;

/**
 * One word of a command Orrery runs on the server. OpenSSH joins the words with spaces into one
 * command text for the remote shell, so each is restricted to characters that mean the same
 * literal text to sh, cmd and PowerShell alike: no quoting, escaping or expansion applies, and
 * nothing can be injected. No backslash (an escape to sh): Windows paths use `/`.
 */
const REMOTE_WORD = /^[A-Za-z0-9._:/-]{1,1024}$/;
/** Where an upload is written: an absolute path on a Linux server, as one remote word. */
const UPLOAD_PATH = /^\/[A-Za-z0-9._/-]{1,1023}$/;
/** An absolute path on the server, as one remote word (`C:/…` on Windows). */
const SERVER_PATH = /^(?:\/|[A-Za-z]:\/)[A-Za-z0-9._/-]{0,1023}$/;
/** The server's Orrery CLI: a command name on its PATH, or an absolute path such as a managed wrapper. */
const SERVER_COMMAND = /^(?:[A-Za-z0-9._-]{1,64}|(?:\/|[A-Za-z]:\/)[A-Za-z0-9._/-]{0,1023})$/;

const Port = z.number().int().min(1).max(65535);

/**
 * A profile picked from the user's own tailnet (#1226): the peer's stable node ID, which is what
 * the person picked and what the tunnel dials (its current address, looked up at connect time),
 * and the MagicDNS name it had then, kept to explain a refusal. Only written while the experimental
 * `tailnet-hosts` flag is on (`@orrery/protocol/tailnet`).
 */
export const TailnetBindingSchema = z
  .object({
    node: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/),
    name: z.string().regex(/^(?=.{1,253}$)[a-z0-9](?:[a-z0-9-]{0,62})?(?:\.[a-z0-9](?:[a-z0-9-]{0,62})?)*$/),
  })
  .strict();
export type TailnetBinding = z.infer<typeof TailnetBindingSchema>;
/**
 * One SSH hop, as typed fields only. There is no free-form ssh argument and no ssh config
 * file: everything else about the connection is Orrery's (see `hopArgs`).
 */
const HopShape = {
  /** `user@host` or `host` (the OS user name is the default user). */
  destination: z.string().regex(DESTINATION, "Enter user@host or a host name"),
  sshPort: Port.optional(),
  /** A private key file. Absent: the keys your SSH agent offers. */
  identityFile: z.string().regex(KEY_PATH, "Enter the key file's full path").optional(),
};

export const ConnectionProfileSchema = z
  .object({
    id: z.string().regex(PROFILE_ID),
    name: z.string().trim().min(1).max(80),
    ...HopShape,
    /** One jump host. The tunnel to it is Orrery's own, with its own pinned host key. */
    jump: z.object(HopShape).strict().optional(),
    /** The daemon's port on the remote loopback. */
    remotePort: Port.default(DEFAULT_REMOTE_DAEMON_PORT),
    /**
     * The server's Orrery CLI, which issues and renews this profile's credential (#875): a
     * command on the server's PATH or an absolute path, such as a managed install's wrapper.
     * A profile the app creates gets {@link DEFAULT_SERVER_COMMAND} (`orrery`) when none is
     * entered; an omitted one, saved before 0.8.1, means {@link LEGACY_SERVER_COMMAND} (`orrery`).
     */
    serverCommand: z.string().regex(SERVER_COMMAND, "Enter a command name or a full path without spaces").optional(),
    /** The daemon's workspace config on the server, passed as `--config`. Absent: the CLI's own default. */
    serverConfig: z.string().regex(SERVER_PATH, "Enter the config file's full path, without spaces").optional(),
    /** Observe only: the profile's credential is issued with the read-only `viewer` preset. */
    readOnly: z.boolean().optional(),
    /**
     * Sign in as the owner (#1740): the credential is issued with the `owner` preset, which the
     * Agents and Settings surfaces need. Only by the person's explicit choice, for their own
     * server; absent, an ordinary profile is a bounded `client`. Never with `readOnly`.
     */
    owner: z.boolean().optional(),
    /**
     * Bound to a node on the user's tailnet (#1226): ssh dials that node's current Tailscale
     * address instead of the destination's host, and a node that is gone fails closed. Never
     * with a jump host. Absent on every profile saved without the `tailnet-hosts` flag.
     */
    tailnet: TailnetBindingSchema.optional(),
  })
  .strict();
export type ConnectionProfile = z.infer<typeof ConnectionProfileSchema>;
export type ConnectionProfileInput = z.input<typeof ConnectionProfileSchema>;

/** A profile id from a display name: stable, file-name safe, unique within `taken`. */
export function profileIdFor(name: string, taken: ReadonlySet<string>): string {
  const base =
    name
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      // Dash runs are already one long, so trimming one dash at each end is enough.
      .replace(/^-|-$/g, "")
      .slice(0, 48) || "daemon";
  let id = /^[a-z0-9]/.test(base) ? base : `p-${base}`;
  for (let n = 2; taken.has(id); n++) id = `${base}-${n}`;
  return id;
}

// ---------------------------------------------------------------------------------------
// Tunnel
// ---------------------------------------------------------------------------------------

/**
 * The distinct ways a tunnel fails. Each has one fixed message: ssh's own stderr can carry
 * user names, paths and banners, so it is classified here and never shown or logged.
 */
export type TunnelRefusalCode =
  | "ssh-missing"
  | "host-key-changed"
  | "host-key-missing"
  | "pin-write-failed"
  | "auth-failed"
  | "unreachable"
  | "forward-failed"
  | "timeout"
  | "closed"
  | "ssh-failed"
  | "tailnet-unavailable"
  | "tailnet-moved"
  | "tailnet-offline"
  | "approval-timeout"
  | "approval-needed";

const REFUSAL_MESSAGES: Record<TunnelRefusalCode, string> = {
  "ssh-missing":
    "No ssh client was found. Install OpenSSH (on Windows: Settings > Optional features > OpenSSH Client) and try again.",
  "host-key-changed":
    "The server's SSH host key does not match the key pinned for this profile. If the server was reinstalled or its key rotated on purpose, forget the pinned key and connect again; otherwise do not connect.",
  "host-key-missing":
    "The SSH host key pinned for this profile is missing, empty or unreadable. Orrery will not trust whatever key the server presents now: if you expect this, forget the pinned key and connect again; otherwise do not connect.",
  "pin-write-failed":
    "Orrery could not record this server's pinned host key on this computer, so it did not use the connection. Check that the app's data folder is writable and has free space, then connect again.",
  "auth-failed":
    "SSH authentication failed. Orrery uses your existing SSH keys and agent without prompting: check that `ssh <destination>` works without a password prompt.",
  unreachable: "The SSH server could not be reached. Check the host name, port and network.",
  "forward-failed":
    "SSH connected but could not open the local tunnel port. Another program may be using it; try again.",
  timeout: "The SSH connection did not finish opening in time.",
  closed: "The tunnel was closed.",
  "ssh-failed": "ssh exited before the tunnel opened.",
  "tailnet-unavailable":
    "This profile connects through your tailnet, and Tailscale is not running or not signed in on this computer. Start Tailscale and connect again.",
  "tailnet-moved":
    "The machine this profile was set up for is no longer on your tailnet, or its name now belongs to a different machine. Orrery will not connect to another machine in its place: pick the machine from your tailnet again.",
  "tailnet-offline": "The machine this profile connects to is offline on your tailnet.",
  "approval-timeout": "The login was not approved in time. Connect again and approve it in your browser when asked.",
  "approval-needed":
    "This machine's tailnet policy asks you to approve the login in your browser (Tailscale SSH check mode), and nobody can be asked here. Approve one yourself from this computer, as the same account: connect to the machine in the desktop app, or run `tailscale ssh` to it. Then try again. For unattended use, your tailnet policy needs an `accept` rule for this machine.",
};

export class TunnelRefusal extends Error {
  override readonly name = "TunnelRefusal";
  constructor(readonly code: TunnelRefusalCode) {
    super(REFUSAL_MESSAGES[code]);
  }
}

/**
 * Classify ssh's stderr into one refusal. Only ssh's own error lines count: `-v` debug lines
 * mention every option and address it tried. Order matters: a changed key also says
 * "verification failed", and a dropped forward logs "Connection refused" for its channel.
 */
export function classifySshFailure(stderr: string): TunnelRefusalCode {
  stderr = stderr
    .split(/\r?\n/)
    .filter((line) => !/^debug\d:/.test(line) && !/^channel \d+: open failed/.test(line))
    .join("\n");
  if (/REMOTE HOST IDENTIFICATION HAS CHANGED|Host key verification failed|host key for .* has changed/i.test(stderr))
    return "host-key-changed";
  // Before auth: Windows reports a taken port as "bind [127.0.0.1]:N: Permission denied".
  if (/cannot listen to port|Could not request local forwarding|Address already in use|^bind .*:/im.test(stderr))
    return "forward-failed";
  if (
    /Permission denied \(|Too many authentication failures|no matching host key type|Authentication failed/i.test(
      stderr,
    )
  )
    return "auth-failed";
  if (
    /Could not resolve hostname|Name or service not known|No route to host|Connection refused|Connection timed out|Network is unreachable|Operation timed out|Connection closed by|kex_exchange_identification|Connection reset/i.test(
      stderr,
    )
  )
    return "unreachable";
  return "ssh-failed";
}

/** Escape a path for an ssh `-o` value: `%` tokens, whitespace-split lists, Windows separators. */
export function sshOptionPath(path: string): string {
  if (/["\r\n]/.test(path)) throw new Error("Unsupported character in an ssh option path");
  return `"${path.replace(/\\/g, "/").replace(/%/g, "%%")}"`;
}

export type TunnelState =
  | { phase: "starting" }
  | { phase: "open"; localPort: number }
  | { phase: "reconnecting"; attempt: number; refusal: TunnelRefusalCode }
  | { phase: "failed"; refusal: TunnelRefusalCode }
  | { phase: "closed" };

export interface SshTunnelOptions {
  profile: ConnectionProfile;
  /**
   * The per-profile pin file for the daemon's server. Missing or empty: the first connect
   * pins (accept-new). A jump host has its own beside it, `<file>.jump`.
   */
  knownHostsFile: string;
  /** Default `ssh` from PATH. */
  sshBinary?: string;
  /**
   * Test seam. `stdin` is what the real spawn gives ssh: a pipe for a hop that carries a
   * connection or a command, nothing for a forwarding ssh.
   */
  spawn?: (command: string, args: readonly string[], stdin: SshStdin) => ChildProcess;
  /** Test seam over `markPinEnrolled`. */
  markEnrolled?: (knownHostsFile: string) => void;
  /** Test seam: pick the local port. Default: an ephemeral loopback port from the OS. */
  pickPort?: () => Promise<number>;
  /** How long each ssh may take to authenticate and bind. Default 30 s. */
  readyTimeoutMs?: number;
  /** Restart backoff after the tunnel was open. Default 1 s doubling to 30 s. */
  backoff?: { initialMs: number; maxMs: number };
  onState?: (state: TunnelState) => void;
  /**
   * The keys (`tunnelKeyIdentity`) the tunnel must be sealed with. Pins that vouch for any
   * other keys refuse `host-key-changed` before a stream or command is carried.
   */
  expectKeys?: string;
  /**
   * Never trust a key on first use: every hop must already be pinned, or the tunnel refuses
   * `host-key-missing` before that hop's ssh starts. For administrative connections, such as
   * revoking a credential, that must reach the server the credential came from or nothing.
   */
  pinnedOnly?: boolean;
  /**
   * For a profile bound to a tailnet node (`profile.tailnet`, #1226): the host to dial now,
   * looked up from the node's stable ID. Rejects with a `TunnelRefusal` (`tailnet-*`), which the
   * tunnel passes on before any ssh starts. A tailnet profile without it refuses
   * `tailnet-unavailable`.
   */
  resolveHost?: () => Promise<string>;
  /**
   * Called when a hop's login waits for the person's approval in a browser (Tailscale SSH check
   * mode, #1228), with the link to show them. That hop then waits up to `approvalTimeoutMs`
   * instead of its ordinary timeout. Without it nobody can be asked, so the tunnel
   * refuses `approval-needed` at once instead of waiting out its timeout.
   */
  onLoginApproval?: (url: string) => void;
  /**
   * The control planes whose approval pages are passed on, as https origins: the default is
   * Tailscale's own (`TAILSCALE_LOGIN_ORIGINS`). A banner naming any other origin is the
   * server's untrusted text, never an approval link, and leaves the ordinary timeout.
   */
  approvalOrigins?: readonly string[];
  /** How long a login may wait for approval once its link was shown. Default 10 minutes. */
  approvalTimeoutMs?: number;
}

/** Tailscale's coordination server, where its SSH check mode sends the person to approve. */
export const TAILSCALE_LOGIN_ORIGINS: readonly string[] = ["https://login.tailscale.com"];

/** A failure that a restart cannot fix: it needs the person. */
const PERMANENT: ReadonlySet<TunnelRefusalCode> = new Set([
  "ssh-missing",
  "host-key-changed",
  "host-key-missing",
  "pin-write-failed",
  "auth-failed",
  "tailnet-moved",
  "approval-timeout",
]);

/** How long a login may wait for the person to approve it in a browser (Tailscale SSH check mode). */
const APPROVAL_TIMEOUT_MS = 10 * 60_000;

/**
 * The approval link in a Tailscale SSH check-mode banner (#1228), or `undefined` for any other
 * line. The server holds a login under a `check` rule and sends, before authentication:
 * `# Tailscale SSH requires an additional check.` then `# To authenticate, visit: <url>`. ssh
 * prints banners on stderr, and any server can print one, so the banner proves nothing: only an
 * https URL with no credentials whose origin is one of `origins` (the tailnet's control plane,
 * an explicit policy) is taken. It is offered to the person to open, never opened or fetched by
 * Orrery on its own.
 */
export function loginApprovalUrl(
  line: string,
  origins: readonly string[] = TAILSCALE_LOGIN_ORIGINS,
): string | undefined {
  const match = /^#?\s*To authenticate, visit:\s*(https:\/\/\S{1,2000})\s*$/.exec(line);
  if (!match) return undefined;
  try {
    const url = new URL(match[1]!);
    if (url.protocol !== "https:" || url.username || url.password || !origins.includes(url.origin)) return undefined;
    return url.href;
  } catch {
    return undefined;
  }
}
const STDERR_TAIL = 16 * 1024;
/** The most a remote command may print: Orrery's CLI prints one small JSON record. */
const REMOTE_OUTPUT_LIMIT = 64 * 1024;
/** How long a command's output may keep flowing after ssh exited. */
const REMOTE_DRAIN_MS = 2_000;

/** What a command run on the server returned (see `SshTunnel.run`). */
export interface RemoteResult {
  code: number;
  stdout: string;
  /** The command's own error lines, without ssh's: to classify, never to show or log. */
  serverLines: string[];
  /**
   * The CLI that actually ran, when {@link withLegacyServerCommand} ran another than the one
   * asked for: what a credential it issued must be revoked through.
   */
  ranAs?: string;
}

/**
 * The name {@link DEFAULT_SERVER_COMMAND} had before the rename to Orrery: a profile the app
 * creates now names the new CLI, and a server installed before the rename has only this one.
 * Never the bare {@link LEGACY_SERVER_COMMAND}: nothing falls back to that.
 */
export const RENAMED_SERVER_COMMAND = "orca-cli"; // rename-keep: the CLI's name on a server installed before the rename

/**
 * The ids of the credentials a server CLI's output holds the token of. The command may have
 * issued one although its answer cannot be read: a shell start-up file that prints text puts
 * that around the JSON. Only for taking such a credential back, never for using it.
 */
export function issuedCredentialIds(stdout: string): string[] {
  return [...new Set([...stdout.matchAll(/\borca1\.([A-Za-z0-9_-]{12})\.[A-Za-z0-9_-]/g)].map((match) => match[1]!))];
}

/**
 * `auth list --json`'s answer as unchecked JSON, also when the server's shell printed lines
 * before it. `undefined` when no list can be read from it. An empty list counts only when it is
 * the whole output: among other text, `[]` may be anything.
 */
export function listedJson(stdout: string): unknown[] | undefined {
  const parse = (text: string): unknown[] | undefined => {
    try {
      const value: unknown = JSON.parse(text);
      return Array.isArray(value) ? value : undefined;
    } catch {
      return undefined;
    }
  };
  const whole = parse(stdout);
  if (whole) return whole;
  let tries = 0;
  for (const match of stdout.matchAll(/^\[/gm)) {
    if (++tries > 64) return undefined;
    const value = parse(stdout.slice(match.index));
    if (value?.length) return value;
  }
  return undefined;
}

/** The shell found no such command: 127 (sh), 9009 or "is not recognized as" (cmd). */
export function commandNotFound(result: RemoteResult): boolean {
  return result.code === 127 || result.code === 9009 || /is not recognized as/i.test(result.serverLines.join("\n"));
}

/**
 * `run`, which runs a server CLI command, but a command for the default CLI that the server
 * does not have is run once more under the name from before the rename: a server set up
 * before it has only that one. Nothing ran the first time, so nothing runs twice.
 */
export function withLegacyServerCommand(
  run: (command: string[]) => Promise<RemoteResult>,
  names: { current: string; legacy: string } = { current: DEFAULT_SERVER_COMMAND, legacy: RENAMED_SERVER_COMMAND },
): (command: string[]) => Promise<RemoteResult> {
  return async (command) => {
    const result = await run(command);
    if (command[0] !== names.current || names.current === names.legacy) return result;
    if (!commandNotFound(result)) return result;
    return { ...(await run([names.legacy, ...command.slice(1)])), ranAs: names.legacy };
  };
}

/**
 * Where a pin file stands. `none`: never enrolled, so the next connect may pin whatever the
 * server presents (accept-new). `pinned`: a readable key is on file. `broken`: the pin was
 * enrolled before (its marker `<file>.enrolled` exists) or the file exists, but it is now
 * missing, empty or unreadable. A broken pin fails closed until `forgetPin` resets it:
 * otherwise deleting or truncating the file would silently re-enroll a new key.
 */
export type PinState = "none" | "pinned" | "broken";

export function pinState(knownHostsFile: string): PinState {
  let text: string;
  try {
    text = readFileSync(knownHostsFile, "utf8");
  } catch (error) {
    const missing = (error as NodeJS.ErrnoException).code === "ENOENT";
    return missing && !existsSync(enrollmentMarker(knownHostsFile)) ? "none" : "broken";
  }
  // A known_hosts line: `<host pattern> <key type> <base64 key>`.
  const keyLine = /^[^#\s]\S*\s+\S+\s+[A-Za-z0-9+/]+=*(\s|$)/m;
  return keyLine.test(text) ? "pinned" : "broken";
}

/**
 * The key a pin file vouches for, as `<type> <base64>` (one per line, sorted), or `undefined`
 * when the file holds none. What a credential is bound to: a reset pin is another server.
 */
export function pinnedKeyIdentity(knownHostsFile: string): string | undefined {
  let text: string;
  try {
    text = readFileSync(knownHostsFile, "utf8");
  } catch {
    return undefined;
  }
  return keyIdentityOf(text);
}

/**
 * The keys a profile's pins vouch for, server and jump host, as one string: what a
 * credential is bound to, and what `SshTunnel.pinnedKeys` reports for the pins it sealed.
 */
export function tunnelKeyIdentity(knownHostsFile: string, jump: boolean): string {
  return JSON.stringify([
    pinnedKeyIdentity(knownHostsFile) ?? null,
    jump ? (pinnedKeyIdentity(`${knownHostsFile}.jump`) ?? null) : null,
  ]);
}

function keyIdentityOf(text: string): string | undefined {
  const keys = [...text.matchAll(/^[^#\s]\S*\s+(\S+)\s+([A-Za-z0-9+/]+=*)(?:\s|$)/gm)].map(
    (match) => `${match[1]} ${match[2]}`,
  );
  return keys.length ? [...new Set(keys)].sort().join("\n") : undefined;
}

/** True only for a usable pin; `broken` is not pinned. */
export function pinnedHostKey(knownHostsFile: string): boolean {
  return pinState(knownHostsFile) === "pinned";
}

function enrollmentMarker(knownHostsFile: string): string {
  return `${knownHostsFile}.enrolled`;
}

/** Record that this pin file was enrolled, so a later loss of it fails closed. */
export function markPinEnrolled(knownHostsFile: string): void {
  if (pinState(knownHostsFile) !== "pinned" || existsSync(enrollmentMarker(knownHostsFile))) return;
  writeFileSync(enrollmentMarker(knownHostsFile), "enrolled\n", { mode: 0o600 });
}

/** The explicit reset: the next connect enrolls whatever key the server presents. */
export function forgetPin(knownHostsFile: string): void {
  rmSync(knownHostsFile, { force: true });
  rmSync(enrollmentMarker(knownHostsFile), { force: true });
}

/** One ssh process: who to reach, which pin and alias to check it against, what to forward. */
export interface HopSpec {
  /** `[user@]host` to hand ssh. For the hop behind a jump host, `[user@]127.0.0.1`. */
  target: string;
  port?: number | undefined;
  identityFile?: string | undefined;
  knownHostsFile: string;
  /** The name the pin is recorded under, independent of the address ssh dials. */
  hostKeyAlias: string;
  /** A persistent `-L` forward, `127.0.0.1:<local>:<host>:<port>` (the jump host). */
  forward?: string | undefined;
  /** Or one connection's `-W <host>:<port>`, carried on stdin/stdout (the daemon). */
  stdio?: string | undefined;
}

/** Thrown before ssh starts when a remote command word could be read by a shell. */
export class RemoteCommandRefused extends Error {
  override readonly name = "RemoteCommandRefused";
}

/** Refuse a command with a word a shell could read as anything but itself (see `REMOTE_WORD`). */
export function assertRemoteCommand(command: readonly string[]): void {
  if (!command.length) throw new RemoteCommandRefused("No remote command");
  for (const word of command)
    if (!REMOTE_WORD.test(word)) throw new RemoteCommandRefused("A remote command word has unsupported characters");
}

/** The argv for running `command` on the hop's server instead of forwarding (see `hopArgs`). */
export function commandArgs(hop: HopSpec, command: readonly string[]): string[] {
  assertRemoteCommand(command);
  return remoteArgs(hop, command);
}

/**
 * The argv for the one command whose words `commandArgs` refuses: `upload`'s, with fixed flags and
 * a checked destination. `dd` reads the standard input it was given; `cp /dev/stdin` opens it
 * again, which fails over Tailscale SSH, where root owns that pipe.
 */
export function uploadArgs(hop: HopSpec, remotePath: string): string[] {
  if (!UPLOAD_PATH.test(remotePath) || remotePath.split("/").includes(".."))
    throw new RemoteCommandRefused("An upload goes to an absolute path on the server");
  return remoteArgs(hop, ["dd", "bs=64K", "status=none", `of=${remotePath}`]);
}

function remoteArgs(hop: HopSpec, command: readonly string[]): string[] {
  const args = hopArgs({ ...hop, stdio: "-" });
  const w = args.indexOf("-W");
  return [...args.slice(0, w), ...args.slice(w + 2), ...command];
}

/** A profile's ssh processes: the optional persistent jump, and the per-connection daemon hop. */
export interface TunnelHops {
  jump?: HopSpec | undefined;
  daemon: HopSpec;
}

/**
 * The full argv for one hop. Nothing from an ssh config file applies (`-F none`: not the
 * user's, not the system's), so `Host *` blocks, `Include`, `Match exec`, `ProxyCommand`,
 * `LocalCommand`, extra forwards and other trust sources cannot change the tunnel. Every
 * option that matters is set here, and the pin file is both the user and the global
 * known-hosts source, so the pin is the only host trust.
 */
export function hopArgs(hop: HopSpec): string[] {
  const pins = sshOptionPath(hop.knownHostsFile);
  const options = [
    "BatchMode=yes",
    "ExitOnForwardFailure=yes",
    `StrictHostKeyChecking=${pinnedHostKey(hop.knownHostsFile) ? "yes" : "accept-new"}`,
    `UserKnownHostsFile=${pins}`,
    `GlobalKnownHostsFile=${pins}`,
    `HostKeyAlias=${hop.hostKeyAlias}`,
    "CheckHostIP=no",
    "UpdateHostKeys=no",
    "VerifyHostKeyDNS=no",
    "CanonicalizeHostname=no",
    "ProxyCommand=none",
    "ProxyJump=none",
    "ControlMaster=no",
    "ControlPath=none",
    "ForwardAgent=no",
    "ForwardX11=no",
    "PermitLocalCommand=no",
    "ClearAllForwardings=no",
    "Tunnel=no",
    "AddKeysToAgent=no",
    "ConnectTimeout=15",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=3",
    ...(hop.identityFile ? ["IdentitiesOnly=yes"] : []),
  ];
  return [
    "-F",
    "none",
    ...(hop.stdio ? [] : ["-N"]),
    "-T",
    // `-v` is what tells Orrery the forward is bound ("Entering interactive session") and which
    // host key the server presented. Its output is parsed, never shown or logged.
    "-v",
    ...options.flatMap((option) => ["-o", option]),
    // `-i` goes through ssh's `%` token expansion; the path is absolute, so no `~`.
    ...(hop.identityFile ? ["-i", hop.identityFile.replace(/%/g, "%%")] : []),
    ...(hop.port ? ["-p", String(hop.port)] : []),
    ...(hop.stdio ? ["-W", hop.stdio] : ["-L", hop.forward ?? ""]),
    "--",
    hop.target,
  ];
}

function hostOf(destination: string): string {
  return destination.slice(destination.lastIndexOf("@") + 1);
}
function userOf(destination: string): string | undefined {
  const at = destination.lastIndexOf("@");
  return at < 0 ? undefined : destination.slice(0, at);
}

/**
 * The ssh processes for a profile. The daemon hop is one `ssh -W 127.0.0.1:<daemon port>`
 * per connection. Behind a jump host, a persistent ssh to the jump host forwards a private
 * loopback port to the server's sshd, and each daemon hop reaches the server through that
 * port; each server has its own pinned key. Exported for tests.
 */
export function tunnelHops(profile: ConnectionProfile, knownHostsFile: string, jumpPort?: number): TunnelHops {
  const server = {
    identityFile: profile.identityFile,
    knownHostsFile,
    hostKeyAlias: `orca-${profile.id}`, // rename-keep: the alias existing known_hosts entries are pinned under
    stdio: `127.0.0.1:${profile.remotePort}`,
  };
  if (!profile.jump) return { daemon: { ...server, target: profile.destination, port: profile.sshPort } };
  if (!jumpPort) throw new Error("A jump host needs a private loopback port");
  const user = userOf(profile.destination);
  return {
    jump: {
      target: profile.jump.destination,
      port: profile.jump.sshPort,
      identityFile: profile.jump.identityFile,
      knownHostsFile: `${knownHostsFile}.jump`,
      hostKeyAlias: `orca-${profile.id}-jump`, // rename-keep: the alias existing known_hosts entries are pinned under
      forward: `127.0.0.1:${jumpPort}:${hostOf(profile.destination)}:${profile.sshPort ?? 22}`,
    },
    daemon: { ...server, target: user ? `${user}@127.0.0.1` : "127.0.0.1", port: jumpPort },
  };
}

export async function ephemeralLoopbackPort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.unref();
    server.once("error", reject);
    server.listen({ host: "127.0.0.1", port: 0, exclusive: true }, () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => (port ? resolve(port) : reject(new Error("No ephemeral port"))));
    });
  });
}

/** The jump host's ssh, one start of it: whether it is bound and still alive. */
interface Generation {
  children: ChildProcess[];
  ready: boolean;
  lost: boolean;
}

/** One `ssh -W` stream to the daemon: one TCP connection's worth of authenticated channel. */
interface Stream {
  child: ChildProcess;
  socket?: Duplex;
  authenticated: boolean;
  /** Refused after ssh authenticated (the pin could not be recorded): already reported. */
  refused?: boolean;
  /** Settles once ssh has authenticated the server against its pin (or failed to). */
  ready: Promise<void>;
}

function alive(child: ChildProcess): boolean {
  return child.exitCode === null && child.signalCode === null;
}

/**
 * The socket-like surface `http.Agent` and `ws` touch on a connection they did not dial.
 * A stdio stream has no TCP options; these are no-ops.
 */
function asSocket(stream: Duplex): Duplex {
  const socket = stream as Duplex & Record<string, unknown>;
  const self = () => socket;
  for (const method of ["setKeepAlive", "setNoDelay", "setTimeout", "ref", "unref"])
    if (typeof socket[method] !== "function") socket[method] = self;
  return socket;
}

/**
 * One app-owned ssh connection to a profile's daemon.
 *
 * **Credential-bearing traffic never crosses an unauthenticated hop.** Each connection to the
 * daemon is its own `ssh -W 127.0.0.1:<daemon port>` process: ssh authenticates the server
 * against its pin and the person's key, then carries that connection's bytes over its own
 * stdio. `connect()` returns that stream, so a client that sends through it is bound to the
 * exact authenticated channel, and the bytes go nowhere if ssh fails first. When the stream's
 * ssh ends, so does the connection; nothing is redialled under it. No local port forward
 * exists that another local process could take over while ssh is down.
 *
 * `url` is a loopback listener the tunnel holds for its whole life, so the address is unique
 * and anything that does dial it still goes over a fresh authenticated stream. The app's own
 * client never dials it: it uses `connect()`.
 *
 * Behind a jump host, a persistent app-owned ssh forwards a private loopback port to the
 * server's sshd (with its own pin), restarted with backoff while the tunnel lives. Each
 * daemon stream connects through that port and authenticates the *server* end to end, so a
 * process that took the private port could not impersonate it; a jump loss still ends every
 * stream at once.
 *
 * `open()` establishes it once (no retries: the caller is probing and the person is waiting
 * on the answer). A stream that cannot authenticate afterwards turns the state to
 * `reconnecting` (or `failed` for what only the person can fix: changed or missing host
 * key, failed auth, no ssh), and the next successful stream turns it back to `open`.
 */
export class SshTunnel {
  private jump: Generation | undefined;
  private hops: TunnelHops | undefined;
  private listener: Server | undefined;
  private readonly accepted = new Set<Socket>();
  private readonly streams = new Set<Stream>();
  /** Trust no key on first use (`SshTunnelOptions.pinnedOnly`, and every `runOnce`). */
  private pinnedOnly = false;
  /** Commands running on the server (`exec`), stopped with the tunnel. */
  private readonly commands = new Set<ChildProcess>();
  private port: number | undefined;
  private closed = false;
  private restartTimer: NodeJS.Timeout | undefined;
  private attempt = 0;
  private stateNow: TunnelState = { phase: "starting" };
  private fingerprint: string | undefined;
  private channelRefusedAt = 0;
  /** The keys of the pins this tunnel sealed (see `pinnedKeys`). */
  private sealedKeys: string | undefined;
  /** This tunnel's private copies of its pins, removed when it closes. */
  private readonly sessionPins: string[] = [];

  constructor(private readonly options: SshTunnelOptions) {
    this.pinnedOnly = options.pinnedOnly === true;
  }

  get state(): TunnelState {
    return this.stateNow;
  }
  get localPort(): number | undefined {
    return this.port;
  }
  get url(): string | undefined {
    return this.port ? `http://127.0.0.1:${this.port}` : undefined;
  }
  /**
   * The keys (`tunnelKeyIdentity`) every stream and command of this tunnel is verified
   * against, once its hops are pinned. The tunnel seals its pins then: it copies them into
   * files of its own and checks every later ssh against those copies, so a pin file changed
   * while the tunnel lives changes nothing it carries. `undefined` until sealed.
   */
  get pinnedKeys(): string | undefined {
    return this.sealedKeys;
  }
  /** The host key the server presented on the last successful connect, `SHA256:…`. */
  get hostKeyFingerprint(): string | undefined {
    return this.fingerprint;
  }
  /**
   * True while the tunnel is open and, behind a jump host, the jump's ssh is bound and
   * running. Advisory: the binding that matters is that credential-bearing bytes only ever
   * travel through `connect()`.
   */
  transportVerified(): boolean {
    return !this.closed && this.stateNow.phase === "open" && this.jumpUp();
  }
  /**
   * The remote end refused a forwarded connection within `withinMs`: ssh works, but nothing
   * listens on the daemon port. Lets a caller turn a failed probe into the right sentence.
   */
  remoteRefused(withinMs = 10_000): boolean {
    return this.channelRefusedAt > 0 && Date.now() - this.channelRefusedAt <= withinMs;
  }

  async open(): Promise<string> {
    if (this.closed) throw new TunnelRefusal("closed");
    if (this.listener) throw new Error("Tunnel already open");
    this.setState({ phase: "starting" });
    try {
      this.port = await this.listen();
      await this.prepare();
      await this.probe();
      // Pinned on first use by the probe: sealed now, before anything is carried.
      if (this.pinsComplete()) this.seal();
      this.attempt = 0;
      this.setState({ phase: "open", localPort: this.port });
    } catch (error) {
      const refusal = error instanceof TunnelRefusal ? error.code : "ssh-failed";
      await this.shutdown();
      this.setState({ phase: "failed", refusal });
      throw error instanceof TunnelRefusal ? error : new TunnelRefusal(refusal);
    }
    return this.url!;
  }

  /**
   * Run one command on the profile's server (behind its jump host, if any) and collect its
   * output: Orrery's own CLI there, for credential setup (#875). Opens nothing that outlives
   * the call. A command never trusts a key on first use: the server (and its jump host) must
   * already be pinned, from an earlier connect, or it refuses `host-key-missing` before ssh
   * starts. The command's words must pass `REMOTE_WORD`. ssh's own failures reject with a
   * `TunnelRefusal`; a command that ran resolves with its exit code, standard output, and
   * the server's error lines (to classify, never to show or log).
   */
  static run(options: SshTunnelOptions, command: readonly string[], timeoutMs = 60_000): Promise<RemoteResult> {
    return new SshTunnel({ ...options, pinnedOnly: true }).runOnce(command, timeoutMs);
  }

  /**
   * `run` on a tunnel that was never opened: it is closed when the command ends. Like `run`,
   * every hop must already be pinned, the jump host's too.
   */
  async runOnce(command: readonly string[], timeoutMs = 60_000): Promise<RemoteResult> {
    if (this.listener || this.hops) throw new Error("Tunnel already in use");
    this.pinnedOnly = true;
    try {
      await this.prepare();
      return await this.exec(command, timeoutMs);
    } finally {
      await this.close();
    }
  }

  /** Run a command on the server of an open tunnel (see `run`). */
  /**
   * `input`, when given, is the command's standard input (a program for `python3 -`, say),
   * written once and closed; otherwise the command reads an empty standard input.
   */
  async exec(command: readonly string[], timeoutMs = 60_000, input?: string | Readable): Promise<RemoteResult> {
    return this.execArgs((hop) => commandArgs(hop, command), timeoutMs, input);
  }

  private async execArgs(
    argsFor: (hop: HopSpec) => string[],
    timeoutMs: number,
    input?: string | Readable,
  ): Promise<RemoteResult> {
    if (this.closed || !this.hops) throw new TunnelRefusal("closed");
    if (!this.jumpUp()) throw new TunnelRefusal("unreachable");
    const hop = this.hops.daemon;
    // Commands administer the server's credentials: only ever on a server, and behind a jump
    // host, that is already pinned. The pin is read once, into the arguments ssh gets.
    // Only through sealed pins: every hop pinned, and checked against the tunnel's own copies.
    if (this.sealedKeys === undefined) throw new TunnelRefusal("host-key-missing");
    const args = argsFor(hop);
    if (!args.includes("StrictHostKeyChecking=yes")) throw new TunnelRefusal("host-key-missing");
    let child: ChildProcess;
    try {
      child = (this.options.spawn ?? defaultSpawn)(this.options.sshBinary ?? "ssh", args, "pipe");
    } catch {
      throw new TunnelRefusal("ssh-missing");
    }
    this.commands.add(child);
    child.once("exit", () => this.commands.delete(child));
    return new Promise<RemoteResult>((resolve, reject) => {
      let authenticated = false;
      let failed = false;
      let tail = "";
      const serverLines: string[] = [];
      const stdout: Buffer[] = [];
      let size = 0;
      let waitingApproval = false;
      const refuse = (refusal: TunnelRefusal) => {
        failed = true;
        clearTimeout(timer);
        reject(refusal);
        child.kill();
      };
      const expire = () => refuse(new TunnelRefusal(waitingApproval ? "approval-timeout" : "timeout"));
      let timer = setTimeout(expire, timeoutMs);
      const approval = this.approvalWatch((ms) => {
        waitingApproval = true;
        clearTimeout(timer);
        timer = setTimeout(expire, Math.max(ms, timeoutMs));
      }, refuse);
      child.stdout?.on("data", (chunk: Buffer) => {
        size += chunk.length;
        if (size <= REMOTE_OUTPUT_LIMIT) stdout.push(chunk);
      });
      watchLines(child, (line) => {
        tail = (tail + line + "\n").slice(-STDERR_TAIL);
        if (authenticated) {
          // After authentication, what is not ssh's own debug output is the command's.
          if (!/^debug\d:/.test(line) && serverLines.length < 64) serverLines.push(line.slice(0, 512));
          return;
        }
        if (approval(line)) return;
        if (/^debug1: Entering interactive session/.test(line)) authenticated = true;
      });
      child.once("error", (error: NodeJS.ErrnoException) => {
        if (failed) return;
        failed = true;
        clearTimeout(timer);
        reject(new TunnelRefusal(error.code === "ENOENT" ? "ssh-missing" : "ssh-failed"));
      });
      // A result is read only once ssh has exited and its output is drained (`close`), and
      // drainage is bounded: output that never ends is a failure, not a partial result.
      let exitCode: number | null = null;
      let drain: ReturnType<typeof setTimeout> | undefined;
      child.once("exit", (code) => {
        clearTimeout(timer);
        exitCode = code;
        if (failed) return;
        drain = setTimeout(() => {
          failed = true;
          reject(new TunnelRefusal("ssh-failed"));
          child.stdout?.destroy();
          child.stderr?.destroy();
        }, REMOTE_DRAIN_MS);
      });
      child.once("close", () => {
        clearTimeout(timer);
        if (drain) clearTimeout(drain);
        if (failed) return;
        failed = true;
        if (!authenticated) {
          reject(new TunnelRefusal(classifySshFailure(tail)));
          return;
        }
        if (size > REMOTE_OUTPUT_LIMIT) {
          reject(new TunnelRefusal("ssh-failed"));
          return;
        }
        resolve({ code: exitCode ?? 255, stdout: Buffer.concat(stdout).toString("utf8"), serverLines });
      });
      // A command that exits before reading all of it closes the pipe: that is its result, not ours.
      child.stdin?.on("error", () => {});
      if (input !== undefined && typeof input !== "string") {
        input.once("error", () => child.kill());
        if (child.stdin) input.pipe(child.stdin);
      } else child.stdin?.end(input);
    });
  }

  /**
   * Copy a local file to `remotePath`, an absolute path on the Linux server of an open tunnel
   * (#1234), through the same sealed pins as `exec` (see `uploadArgs`). Rejects unless the copy
   * exited 0; the caller checks what arrived (by digest), since a copy that ran is not proof of
   * what it wrote.
   */
  async upload(localPath: string, remotePath: string, timeoutMs = 30 * 60_000): Promise<void> {
    const source = createReadStream(localPath);
    try {
      const result = await this.execArgs((hop) => uploadArgs(hop, remotePath), timeoutMs, source);
      if (result.code !== 0) throw new TunnelRefusal("ssh-failed");
    } finally {
      source.destroy();
    }
  }

  /**
   * Run one command on the server of an open tunnel and follow it line by line (#879): the
   * server's updater, whose progress the person watches. Like `exec`, only through the pins
   * this tunnel sealed, with the same `commandArgs` (no forward, words that mean themselves
   * to the remote shell), and stopped with the tunnel.
   *
   * Lines the command writes go to `onLine`; ssh's own lines never do (see `runRemote`).
   * Throws a `TunnelRefusal` when the tunnel is not open or not sealed.
   */
  execStreaming(
    command: readonly string[],
    onLine: (stream: "stdout" | "stderr", line: string) => void,
    /** Written to the command's stdin, which then ends: a program for `python3 -` (#1236). */
    input?: string,
  ): RemoteCommand {
    if (this.closed || !this.hops) throw new TunnelRefusal("closed");
    if (this.stateNow.phase === "failed") throw new TunnelRefusal(this.stateNow.refusal);
    if (!this.jumpUp()) throw new TunnelRefusal("unreachable");
    if (this.sealedKeys === undefined) throw new TunnelRefusal("host-key-missing");
    const args = commandArgs(this.hops.daemon, command);
    if (!args.includes("StrictHostKeyChecking=yes")) throw new TunnelRefusal("host-key-missing");
    let child: ChildProcess;
    try {
      child = (this.options.spawn ?? defaultSpawn)(this.options.sshBinary ?? "ssh", args, "pipe");
    } catch {
      throw new TunnelRefusal("ssh-missing");
    }
    this.commands.add(child);
    child.once("exit", () => this.commands.delete(child));
    child.stdin?.on("error", () => {});
    child.stdin?.end(input);
    return runRemote(child, onLine);
  }

  /**
   * A new connection to the daemon over its own authenticated ssh stream. Bytes written
   * before ssh has authenticated wait in ssh, and are discarded if it fails. Throws a
   * `TunnelRefusal` when the tunnel is closed, failed, or its jump host is down.
   */
  connect(): Duplex {
    if (this.closed || !this.hops) throw new TunnelRefusal("closed");
    if (this.stateNow.phase === "failed") throw new TunnelRefusal(this.stateNow.refusal);
    if (!this.jumpUp()) throw new TunnelRefusal("unreachable");
    const stream = this.spawnStream();
    const { stdin, stdout } = stream.child;
    if (!stdin || !stdout) {
      stream.child.kill();
      throw new TunnelRefusal("ssh-failed");
    }
    const socket = asSocket(stdioDuplex(stdin, stdout));
    // ssh never authenticated: there is no connection, and nothing was carried.
    stream.ready.catch((refusal: unknown) => socket.destroy(refusal as Error));
    socket.once("close", () => {
      if (alive(stream.child)) stream.child.kill();
    });
    stream.socket = socket;
    return socket;
  }

  async close(): Promise<void> {
    if (this.closed && !this.listener && !this.jump && this.streams.size === 0) return;
    this.closed = true;
    await this.shutdown();
    this.setState({ phase: "closed" });
  }

  /** Work out the hops and start the jump host, if any: what every stream and command needs. */
  private async prepare(): Promise<void> {
    if (this.closed) throw new TunnelRefusal("closed");
    const { knownHostsFile } = this.options;
    const profile = await this.dialProfile();
    if (this.closed) throw new TunnelRefusal("closed");
    mkdirSync(dirname(knownHostsFile), { recursive: true });
    this.hops = tunnelHops(profile, knownHostsFile, profile.jump ? await ephemeralLoopbackPort() : undefined);
    // Already pinned: sealed before any ssh starts, so even the first one checks the copies.
    if (this.pinsComplete()) this.seal();
    else if (this.pinnedOnly || this.options.expectKeys !== undefined) throw new TunnelRefusal("host-key-missing");
    if (this.hops.jump) await this.launchJump();
  }

  /**
   * The profile as ssh dials it: unchanged, or for a tailnet profile, with the host replaced by
   * the node's current address. The pin is recorded under the profile's alias, so it is checked
   * the same whichever address is dialled.
   */
  private async dialProfile(): Promise<ConnectionProfile> {
    const { profile } = this.options;
    if (!profile.tailnet) return profile;
    if (profile.jump) throw new TunnelRefusal("tailnet-unavailable");
    if (!this.options.resolveHost) throw new TunnelRefusal("tailnet-unavailable");
    let host: string;
    try {
      host = await this.options.resolveHost();
    } catch (error) {
      throw error instanceof TunnelRefusal ? error : new TunnelRefusal("tailnet-unavailable");
    }
    const user = userOf(profile.destination);
    const destination = user ? `${user}@${host}` : host;
    if (!DESTINATION.test(destination)) throw new TunnelRefusal("tailnet-unavailable");
    return { ...profile, destination };
  }

  /**
   * Watch one hop's ssh for a login approval link (#1228). On the first one: tell the caller,
   * and give the hop `approvalTimeoutMs` from now instead of what was left of its timeout. With
   * no one to tell (a daemon's delegation), refuse it instead.
   */
  private approvalWatch(
    rearm: (ms: number) => void,
    refuse: (refusal: TunnelRefusal) => void,
  ): (line: string) => boolean {
    let shown = false;
    return (line) => {
      if (shown) return false;
      const url = loginApprovalUrl(line, this.options.approvalOrigins ?? TAILSCALE_LOGIN_ORIGINS);
      if (!url) return false;
      shown = true;
      if (!this.options.onLoginApproval) {
        refuse(new TunnelRefusal("approval-needed"));
        return true;
      }
      rearm(this.options.approvalTimeoutMs ?? APPROVAL_TIMEOUT_MS);
      this.options.onLoginApproval(url);
      return true;
    };
  }

  private pinsComplete(): boolean {
    const hops = this.hops!;
    return (
      pinState(hops.daemon.knownHostsFile) === "pinned" &&
      (!hops.jump || pinState(hops.jump.knownHostsFile) === "pinned")
    );
  }

  /**
   * Copy the pins into this tunnel's own files and point every hop at them. Each pin is read
   * once, and the keys reported are the keys of exactly what was copied.
   */
  private seal(): void {
    if (this.sealedKeys !== undefined) return;
    const hops = this.hops!;
    const copy = (hop: HopSpec): [HopSpec, string | undefined] => {
      let text: string;
      try {
        text = readFileSync(hop.knownHostsFile, "utf8");
      } catch {
        throw new TunnelRefusal("host-key-missing");
      }
      const session = `${hop.knownHostsFile}.session-${randomBytes(8).toString("hex")}`;
      try {
        writeFileSync(session, text, { mode: 0o600, flag: "wx" });
      } catch {
        throw new TunnelRefusal("pin-write-failed");
      }
      this.sessionPins.push(session);
      return [{ ...hop, knownHostsFile: session }, keyIdentityOf(text)];
    };
    const [daemon, daemonKeys] = copy(hops.daemon);
    const [jump, jumpKeys] = hops.jump ? copy(hops.jump) : [undefined, undefined];
    const keys = JSON.stringify([daemonKeys ?? null, hops.jump ? (jumpKeys ?? null) : null]);
    if (!daemonKeys || (hops.jump && !jumpKeys)) throw new TunnelRefusal("host-key-missing");
    if (this.options.expectKeys !== undefined && keys !== this.options.expectKeys)
      throw new TunnelRefusal("host-key-changed");
    this.hops = { daemon, ...(jump ? { jump } : {}) };
    this.sealedKeys = keys;
  }

  private async shutdown(): Promise<void> {
    this.closed = true;
    if (this.restartTimer) clearTimeout(this.restartTimer);
    this.restartTimer = undefined;
    const streams = [...this.streams];
    this.streams.clear();
    for (const stream of streams) stream.socket?.destroy();
    const jump = this.jump;
    this.jump = undefined;
    if (jump) jump.lost = true;
    for (const socket of this.accepted) socket.destroy();
    this.accepted.clear();
    const listener = this.listener;
    this.listener = undefined;
    const commands = [...this.commands];
    this.commands.clear();
    await Promise.all([
      ...streams.map((stream) => stop(stream.child)),
      ...commands.map(stop),
      ...(jump ? jump.children.map(stop) : []),
      listener ? new Promise<void>((resolve) => listener.close(() => resolve())) : undefined,
    ]);
    for (const file of this.sessionPins.splice(0)) rmSync(file, { force: true });
  }

  private setState(state: TunnelState): void {
    this.stateNow = state;
    this.options.onState?.(state);
  }

  /** Record a pin's enrollment; a failure to write it is a refusal, never a throw out of a handler. */
  private enroll(knownHostsFile: string): void {
    // A sealed tunnel checks its own copies, which are pinned by construction.
    if (this.sealedKeys !== undefined) return;
    try {
      (this.options.markEnrolled ?? markPinEnrolled)(knownHostsFile);
    } catch {
      throw new TunnelRefusal("pin-write-failed");
    }
  }

  private jumpUp(): boolean {
    if (!this.hops?.jump) return true;
    const jump = this.jump;
    return jump !== undefined && jump.ready && !jump.lost && jump.children.every(alive);
  }

  /** Hold the tunnel's loopback address; each connection to it gets its own stream. */
  private async listen(): Promise<number> {
    const server = createServer((socket) => {
      this.accepted.add(socket);
      socket.on("error", () => {});
      socket.once("close", () => this.accepted.delete(socket));
      let upstream: Duplex;
      try {
        upstream = this.connect();
      } catch {
        socket.destroy();
        return;
      }
      socket.pipe(upstream).pipe(socket);
      socket.once("close", () => upstream.destroy());
      upstream.once("close", () => socket.destroy());
    });
    this.listener = server;
    const port = this.options.pickPort ? await this.options.pickPort() : 0;
    await new Promise<void>((resolve, reject) => {
      server.once("error", (error: NodeJS.ErrnoException) =>
        reject(error.code === "EADDRINUSE" || error.code === "EACCES" ? new TunnelRefusal("forward-failed") : error),
      );
      server.listen({ host: "127.0.0.1", port, exclusive: true }, () => resolve());
    });
    const address = server.address();
    if (typeof address !== "object" || !address) throw new TunnelRefusal("forward-failed");
    return address.port;
  }

  /** The first stream: authenticates (and on first use pins) the server, then ends. */
  private async probe(): Promise<void> {
    const stream = this.spawnStream();
    // EOF at once: ssh opens the channel, the daemon sees an empty connection, and ssh
    // exits. A refused channel is still logged, which is what `remoteRefused` reads.
    stream.child.stdin?.end();
    try {
      await stream.ready;
    } catch (error) {
      if (alive(stream.child)) stream.child.kill();
      throw error;
    }
    const linger = setTimeout(() => alive(stream.child) && stream.child.kill(), 10_000);
    linger.unref?.();
    stream.child.once("exit", () => clearTimeout(linger));
  }

  /** Spawn one `ssh -W` to the daemon. Throws `host-key-missing` without spawning. */
  private spawnStream(): Stream {
    const hop = this.hops!.daemon;
    if (pinState(hop.knownHostsFile) === "broken") throw new TunnelRefusal("host-key-missing");
    let child: ChildProcess;
    try {
      child = (this.options.spawn ?? defaultSpawn)(this.options.sshBinary ?? "ssh", hopArgs(hop), "pipe");
    } catch {
      throw new TunnelRefusal("ssh-missing");
    }
    let settle!: (error?: TunnelRefusal) => void;
    const stream: Stream = {
      child,
      authenticated: false,
      ready: new Promise<void>((resolve, reject) => {
        let settled = false;
        settle = (error) => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          if (error) reject(error);
          else resolve();
        };
      }),
    };
    let waitingApproval = false;
    const refuse = (refusal: TunnelRefusal) => {
      settle(refusal);
      child.kill();
    };
    const expire = () => refuse(new TunnelRefusal(waitingApproval ? "approval-timeout" : "timeout"));
    let timer = setTimeout(expire, this.options.readyTimeoutMs ?? 30_000);
    const approval = this.approvalWatch((ms) => {
      waitingApproval = true;
      clearTimeout(timer);
      timer = setTimeout(expire, ms);
    }, refuse);
    this.streams.add(stream);
    let tail = "";
    watchLines(child, (line) => {
      tail = (tail + line + "\n").slice(-STDERR_TAIL);
      if (!stream.authenticated && approval(line)) return;
      const key = /Server host key: \S+ (SHA256:[A-Za-z0-9+/=]+)/.exec(line);
      if (key) this.fingerprint = key[1];
      if (/channel \d+: open failed:|^stdio forwarding failed/.test(line)) this.channelRefusedAt = Date.now();
      // Printed once the server is authenticated against its pin and the person's key accepted.
      if (/^debug1: Entering interactive session/.test(line) && !stream.authenticated && !stream.refused) {
        // The pin is recorded before the connection is used. If it cannot be, the stream
        // is refused here: never ready, closed, and reported like any other refusal.
        try {
          this.enroll(hop.knownHostsFile);
        } catch (error) {
          stream.refused = true;
          const refusal = error instanceof TunnelRefusal ? error.code : "pin-write-failed";
          settle(new TunnelRefusal(refusal));
          stream.socket?.destroy(new TunnelRefusal(refusal));
          child.kill();
          this.streamFailed(refusal);
          return;
        }
        stream.authenticated = true;
        settle();
        if (!this.closed && this.stateNow.phase === "reconnecting" && this.jumpUp()) {
          this.attempt = 0;
          this.setState({ phase: "open", localPort: this.port! });
        }
      }
    });
    child.once("error", (error: NodeJS.ErrnoException) => {
      const refusal = error.code === "ENOENT" ? "ssh-missing" : "ssh-failed";
      tail = "";
      settle(new TunnelRefusal(refusal));
      this.streamFailed(refusal);
    });
    child.once("exit", () => {
      this.streams.delete(stream);
      if (stream.authenticated || stream.refused) return;
      const refusal = classifySshFailure(tail);
      settle(new TunnelRefusal(refusal));
      this.streamFailed(refusal);
    });
    return stream;
  }

  /** A stream after `open()` could not authenticate: show it, and stop for good if it must. */
  private streamFailed(refusal: TunnelRefusalCode): void {
    if (this.closed || this.stateNow.phase === "starting" || this.stateNow.phase === "failed") return;
    if (PERMANENT.has(refusal)) {
      this.fail(refusal);
      return;
    }
    if (this.stateNow.phase === "open") {
      this.attempt += 1;
      this.setState({ phase: "reconnecting", attempt: this.attempt, refusal });
    }
  }

  private fail(refusal: TunnelRefusalCode): void {
    this.setState({ phase: "failed", refusal });
    for (const stream of this.streams) stream.socket?.destroy();
    for (const stream of this.streams) if (alive(stream.child)) stream.child.kill();
  }

  /** Start the jump host's ssh; resolve once its forward is bound. */
  private async launchJump(): Promise<void> {
    const hop = this.hops!.jump!;
    const generation: Generation = { children: [], ready: false, lost: false };
    this.jump = generation;
    try {
      const state = pinState(hop.knownHostsFile);
      if (state === "broken" || (this.pinnedOnly && state !== "pinned")) throw new TunnelRefusal("host-key-missing");
      await this.startJump(generation, hop);
      if (generation.lost || this.jump !== generation) throw new TunnelRefusal("ssh-failed");
      this.enroll(hop.knownHostsFile);
      generation.ready = true;
    } catch (error) {
      generation.lost = true;
      await Promise.all(generation.children.map(stop));
      throw error;
    }
  }

  private startJump(generation: Generation, hop: HopSpec): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      let child: ChildProcess;
      const args = hopArgs(hop);
      if (this.pinnedOnly && !args.includes("StrictHostKeyChecking=yes")) {
        reject(new TunnelRefusal("host-key-missing"));
        return;
      }
      try {
        child = (this.options.spawn ?? defaultSpawn)(this.options.sshBinary ?? "ssh", args, "ignore");
      } catch {
        reject(new TunnelRefusal("ssh-missing"));
        return;
      }
      generation.children.push(child);
      let tail = "";
      let settled = false;
      const settle = (error?: TunnelRefusal) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (error) reject(error);
        else resolve();
      };
      let waitingApproval = false;
      const refuse = (refusal: TunnelRefusal) => {
        settle(refusal);
        child.kill();
      };
      const expire = () => refuse(new TunnelRefusal(waitingApproval ? "approval-timeout" : "timeout"));
      let timer = setTimeout(expire, this.options.readyTimeoutMs ?? 30_000);
      const approval = this.approvalWatch((ms) => {
        waitingApproval = true;
        clearTimeout(timer);
        timer = setTimeout(expire, ms);
      }, refuse);
      watchLines(child, (line) => {
        tail = (tail + line + "\n").slice(-STDERR_TAIL);
        if (!settled && approval(line)) return;
        // Printed once the forward is bound: with ExitOnForwardFailure a forward that could
        // not bind is fatal before this line (the "listening on" line comes before the bind).
        if (/^debug1: Entering interactive session/.test(line)) settle();
      });
      child.once("error", (error: NodeJS.ErrnoException) => {
        const refusal = error.code === "ENOENT" ? "ssh-missing" : "ssh-failed";
        settle(new TunnelRefusal(refusal));
        this.loseJump(generation, refusal);
      });
      child.once("exit", () => {
        const refusal = classifySshFailure(tail);
        settle(new TunnelRefusal(refusal));
        this.loseJump(generation, refusal);
      });
    });
  }

  /** The jump's ssh ended: every daemon stream through it ends now, then it restarts. */
  private loseJump(generation: Generation, refusal: TunnelRefusalCode): void {
    if (generation.lost) return;
    generation.lost = true;
    const wasReady = generation.ready;
    generation.ready = false;
    for (const child of generation.children) if (alive(child)) child.kill();
    for (const stream of this.streams) stream.socket?.destroy();
    for (const stream of this.streams) if (alive(stream.child)) stream.child.kill();
    if (wasReady && this.jump === generation && !this.closed) this.scheduleRestart(refusal);
  }

  private scheduleRestart(refusal: TunnelRefusalCode): void {
    if (this.closed) return;
    if (PERMANENT.has(refusal)) {
      this.fail(refusal);
      return;
    }
    this.attempt += 1;
    this.setState({ phase: "reconnecting", attempt: this.attempt, refusal });
    const { initialMs, maxMs } = this.options.backoff ?? { initialMs: 1_000, maxMs: 30_000 };
    const delay = Math.min(maxMs, initialMs * 2 ** Math.min(this.attempt - 1, 16));
    this.restartTimer = setTimeout(() => {
      this.restartTimer = undefined;
      if (this.closed) return;
      this.launchJump()
        .then(() => {
          if (this.closed) return;
          this.attempt = 0;
          this.setState({ phase: "open", localPort: this.port! });
        })
        .catch((error: unknown) => {
          if (this.closed) return;
          // `launchJump` failed before its forward was bound; nothing of it is left running.
          this.scheduleRestart(error instanceof TunnelRefusal ? error.code : "ssh-failed");
        });
    }, delay);
    this.restartTimer.unref?.();
  }
}

/** How a remote command ended. */
export type RemoteCommandExit =
  | { kind: "exited"; code: number }
  | { kind: "signalled"; signal: string }
  /** ssh failed (no ssh, refused, or lost the session): whether the command ran is not known. */
  | { kind: "refused"; refusal: TunnelRefusalCode };

/** One remote command in flight. */
export interface RemoteCommand {
  readonly exit: Promise<RemoteCommandExit>;
  /** Stop waiting: ends the local ssh, which hangs up the remote session. */
  kill(): void;
}

/** ssh's own lines once a session is up: its debug output, and its closing transfer summary. */
const SSH_OWN_LINE = /^(?:debug\d:|Transferred: sent |Bytes per second: sent )/;

/**
 * Follow a command started with `commandArgs` (#879). ssh runs verbose, and until it logs
 * "Entering interactive session" every stderr line is ssh's own: classified, never passed on,
 * since it can carry user names, paths and banners. After that, ssh's own lines are still
 * dropped and the rest are the command's.
 *
 * ssh that never got that far refused, and is classified from its lines. Exit 255 after it is
 * ssh losing the session (or a command that itself exits 255): `ssh-failed`, which a caller
 * reads as "not known", the safe side. Any other code is the command's.
 */
export function runRemote(
  child: ChildProcess,
  onLine: (stream: "stdout" | "stderr", line: string) => void,
): RemoteCommand {
  let sshTail = "";
  let authenticated = false;
  const lines = (stream: "stdout" | "stderr") => {
    let buffer = "";
    const source = stream === "stdout" ? child.stdout : child.stderr;
    const emit = (line: string) => {
      if (stream === "stdout") return onLine(stream, line);
      if (!authenticated) {
        sshTail = (sshTail + line + "\n").slice(-STDERR_TAIL);
        if (/^debug1: Entering interactive session/.test(line)) authenticated = true;
        return;
      }
      if (!SSH_OWN_LINE.test(line)) onLine(stream, line);
    };
    source?.setEncoding("utf8");
    source?.on("data", (chunk: string) => {
      buffer += chunk;
      let newline: number;
      while ((newline = buffer.indexOf("\n")) >= 0) {
        const line = buffer.slice(0, newline).replace(/\r$/, "");
        buffer = buffer.slice(newline + 1);
        emit(line);
      }
      if (buffer.length > STDERR_TAIL) buffer = buffer.slice(-STDERR_TAIL);
    });
    return new Promise<void>((resolve) => {
      if (!source) return resolve();
      source.once("end", () => {
        if (buffer) emit(buffer.replace(/\r$/, ""));
        resolve();
      });
      source.once("error", () => resolve());
    });
  };
  const drained = Promise.all([lines("stdout"), lines("stderr")]);
  // The raw end of ssh; read once its output is drained, so `authenticated` is final.
  const ended = new Promise<RemoteCommandExit | { code: number | null; signal: NodeJS.Signals | null }>((resolve) => {
    child.once("error", (error: NodeJS.ErrnoException) =>
      resolve({ kind: "refused", refusal: error.code === "ENOENT" ? "ssh-missing" : "ssh-failed" }),
    );
    child.once("close", (code, signal) => resolve({ code, signal }));
  });
  return {
    exit: drained.then(async (): Promise<RemoteCommandExit> => {
      const end = await ended;
      if ("kind" in end) return end;
      if (!authenticated) return { kind: "refused", refusal: classifySshFailure(sshTail) };
      if (end.code === 255) return { kind: "refused", refusal: "ssh-failed" };
      if (end.code !== null) return { kind: "exited", code: end.code };
      return { kind: "signalled", signal: end.signal ?? "unknown" };
    }),
    kill: () => {
      if (alive(child)) child.kill();
    },
  };
}

/** One connection over a child's stdin/stdout. Destroying it ends the child's stdio. */
function stdioDuplex(stdin: Writable, stdout: Readable): Duplex {
  const duplex = new Duplex({
    read: () => {
      stdout.resume();
    },
    write: (chunk: Buffer, _encoding, callback) => {
      stdin.write(chunk, (error) => callback(error ?? null));
    },
    final: (callback) => {
      stdin.end(() => callback());
    },
    destroy: (error, callback) => {
      stdin.destroy();
      stdout.destroy();
      callback(error);
    },
  });
  stdout.on("data", (chunk: Buffer) => {
    if (!duplex.push(chunk)) stdout.pause();
  });
  stdout.once("end", () => duplex.push(null));
  // The process is gone: the connection is over, whatever was still to be written.
  // Give a reader the last bytes first; a connection nobody reads still closes.
  stdout.once("close", () => {
    if (duplex.readableEnded) duplex.destroy();
    else {
      const timer = setTimeout(() => duplex.destroy(), 2_000);
      timer.unref?.();
      duplex.once("end", () => {
        clearTimeout(timer);
        duplex.destroy();
      });
    }
  });
  stdin.on("error", (error) => duplex.destroy(error));
  return duplex;
}

function watchLines(child: ChildProcess, onLine: (line: string) => void): void {
  let buffer = "";
  child.stderr?.setEncoding("utf8");
  child.stderr?.on("data", (chunk: string) => {
    buffer += chunk;
    let newline: number;
    while ((newline = buffer.indexOf("\n")) >= 0) {
      onLine(buffer.slice(0, newline).replace(/\r$/, ""));
      buffer = buffer.slice(newline + 1);
    }
    if (buffer.length > STDERR_TAIL) buffer = buffer.slice(-STDERR_TAIL);
  });
}

async function stop(child: ChildProcess): Promise<void> {
  if (!alive(child)) return;
  const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
  child.kill();
  const timer = setTimeout(() => child.kill("SIGKILL"), 3_000);
  await exited;
  clearTimeout(timer);
}

/**
 * What ssh's standard input is. A `-W` stream carries the connection on it, and a command
 * (`exec`, `follow`) reads its input from it, so both get a pipe that Orrery writes and closes:
 * a command must never inherit "nothing" instead, which on Windows is an input that never
 * ends, and `python3 -` then waits for its program forever (#881). A forwarding ssh (`-N`)
 * reads nothing.
 */
export type SshStdin = "pipe" | "ignore";

function defaultSpawn(command: string, args: readonly string[], stdin: SshStdin): ChildProcess {
  return spawn(command, [...args], { stdio: [stdin, "pipe", "pipe"], windowsHide: true });
}

// ---------------------------------------------------------------------------------------
// Credential slots
// ---------------------------------------------------------------------------------------

/**
 * The OS keychain-backed cipher: Electron `safeStorage` in the app. On Linux the slots use the
 * asynchronous calls when they are there (#1460, as the run-intent journal does since #1293):
 * the synchronous ones ask the keyring inside the call, so the main process, and with it every
 * window, stops until the unlock prompt is answered. macOS and Windows keep the synchronous ones.
 */
export interface SecretCipher {
  isEncryptionAvailable(): boolean;
  getSelectedStorageBackend?(): string;
  encryptString(value: string): Buffer;
  decryptString(value: Buffer): string;
  isAsyncEncryptionAvailable?(): Promise<boolean>;
  encryptStringAsync?(value: string): Promise<Buffer>;
  decryptStringAsync?(value: Buffer): Promise<{ result: string; shouldReEncrypt: boolean }>;
}

export class CredentialStorageUnavailable extends Error {
  override readonly name = "CredentialStorageUnavailable";
  constructor() {
    super(
      "The system keychain is not available, so Orrery cannot store this profile's credential. Unlock or set up your keychain, restart Orrery and try again.",
    );
  }
}

/**
 * The keychain is available, and still did not open the stored credential (#2378). Usually it was
 * sealed under another key, as after the app's settings folder moved with the rename, or its file
 * is damaged; but the platform does not say, so the same bytes may open later. A diagnosis to show
 * and retry, never a reason to replace or revoke the credential without the person asking.
 */
export class CredentialUnreadable extends Error {
  override readonly name = "CredentialUnreadable";
  constructor() {
    super(
      "The credential saved on this computer could not be read. Connect again to retry, sign in again, or import a credential.",
    );
  }
}

/** Header-safe bearer token, the same alphabet the daemon client accepts. */
const TOKEN = /^[A-Za-z0-9._~-]{16,4096}$/;

/**
 * Ciphertext prefixes of a Linux key the keyring handed over: `v11` for the key Chromium keeps
 * in GNOME Keyring or KWallet, `v12` for one from the secret portal. `v10` is Chromium's fixed,
 * publicly known fallback key: what `basic_text` uses, and what the asynchronous API encrypts
 * with after the keyring prompt was cancelled while still reporting itself available (measured
 * on Electron 45, #1293). A credential is never written or read with anything but a keyring key.
 */
const LINUX_KEYRING_PREFIXES = new Set(["v11", "v12"]);
function keyringCiphertext(bytes: Buffer): boolean {
  return LINUX_KEYRING_PREFIXES.has(bytes.subarray(0, 3).toString("latin1"));
}

/** What a bound slot's plaintext starts with: a token never contains a colon or a newline. */
const BOUND_PREFIX = "orrery-bound:v1:";

/** A bound slot was opened for another binding than the one sealed in it (#1646). */
export class CredentialBindingMismatch extends Error {
  override readonly name = "CredentialBindingMismatch";
  constructor() {
    super("The stored credential belongs to another endpoint, so it was not used. Import the credential again.");
  }
}

/**
 * One encrypted credential per profile id, as `<dir>/<id>.credential`. Written atomically
 * with owner-only permissions; read and decrypted on demand, never cached in plaintext here.
 *
 * Reads and writes return promises so that on Linux the keyring is asked without blocking
 * (#1460). A read takes the file's bytes before it awaits anything, and a write puts the file
 * in place only after the cipher answered, so neither ever sees half of the other.
 */
export class CredentialSlots {
  /** Linux with the asynchronous calls: never touch the synchronous ones, which block. */
  readonly asynchronous: boolean;
  /** The sealed bytes that did not open when last read, per slot; other bytes are another credential. */
  private readonly broken = new Map<string, Buffer>();
  constructor(
    private readonly dir: string,
    private readonly cipher: SecretCipher,
    private readonly platform: NodeJS.Platform = process.platform,
  ) {
    this.asynchronous =
      platform === "linux" &&
      typeof cipher.isAsyncEncryptionAvailable === "function" &&
      typeof cipher.encryptStringAsync === "function" &&
      typeof cipher.decryptStringAsync === "function";
  }

  private file(id: string): string {
    if (!PROFILE_ID.test(id)) throw new Error("Invalid profile id");
    return join(this.dir, `${id}.credential`);
  }

  /** Linux `basic_text` is a hard-coded key, not a keychain: never store a credential with it. */
  private basicText(): boolean {
    return this.cipher.getSelectedStorageBackend?.() === "basic_text";
  }

  private assertAvailable(): void {
    if (this.basicText() || !this.cipher.isEncryptionAvailable()) throw new CredentialStorageUnavailable();
  }

  /**
   * The asynchronous ask shows the same keyring prompt, but the main process keeps running
   * while it is up. It does not fail closed on its own: after Cancel it still reports itself
   * available and encrypts with the fallback key, so what it writes is checked as well.
   */
  private async assertAvailableAsync(): Promise<void> {
    if (this.basicText()) throw new CredentialStorageUnavailable();
    let available: boolean;
    try {
      available = await this.cipher.isAsyncEncryptionAvailable!();
    } catch {
      available = false;
    }
    if (!available) throw new CredentialStorageUnavailable();
  }

  has(id: string): boolean {
    try {
      return statSync(this.file(id)).size > 0;
    } catch {
      return false;
    }
  }

  /** The sealed bytes as they are on disk, or `undefined` when there is no such slot. */
  private sealed(id: string): Buffer | undefined {
    try {
      return readFileSync(this.file(id));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw new Error("Cannot read the profile credential", { cause: error });
    }
  }

  /**
   * The plaintext a slot seals. With a `binding` (a saved HTTPS connection's exact endpoint,
   * #1646) the binding is sealed with the token, so the slot only opens for that binding: a
   * slot moved, restored or copied under metadata that names another endpoint is refused.
   */
  private static plain(token: string, binding: string | undefined): string {
    return binding === undefined ? token : `${BOUND_PREFIX}${binding}\n${token}`;
  }

  private token(plain: string, binding?: string): string {
    let rest = plain;
    if (binding !== undefined) {
      const expected = `${BOUND_PREFIX}${binding}\n`;
      if (!plain.startsWith(expected)) throw new CredentialBindingMismatch();
      rest = plain.slice(expected.length);
    }
    const token = rest.trim();
    // Readable, but sealed for an endpoint: never taken as a bare token.
    if (rest.startsWith(BOUND_PREFIX)) throw new Error("Invalid stored profile credential");
    // Opened to something that is no token: another key's bytes, where the cipher does not check them.
    if (!TOKEN.test(token)) throw new CredentialUnreadable();
    return token;
  }

  /** `error` from reading `sealed`, after remembering bytes that did not open. */
  private noting(id: string, sealed: Buffer, error: unknown): unknown {
    if (error instanceof CredentialUnreadable) this.broken.set(id, sealed);
    return error;
  }

  /** `token`, read from slot `id` just now: whatever was remembered about it no longer holds. */
  private opened(id: string, token: string): string {
    this.broken.delete(id);
    return token;
  }

  /**
   * Whether slot `id` did not open when last tried (#2378), for showing it only. Windows
   * tries it here, since DPAPI never prompts. Elsewhere opening the keychain can prompt, so it is
   * known only once a connect has tried: never a reason to skip a read.
   */
  unreadable(id: string, binding?: string): boolean {
    try {
      if (this.platform === "win32") this.readSync(id, binding);
      const sealed = this.sealed(id);
      return sealed !== undefined && this.broken.get(id)?.equals(sealed) === true;
    } catch (error) {
      return error instanceof CredentialUnreadable;
    }
  }

  async read(id: string, binding?: string): Promise<string | undefined> {
    if (!this.asynchronous) return this.readSync(id, binding);
    const sealed = this.sealed(id);
    if (sealed === undefined) return undefined;
    try {
      // Orrery only ever writes a credential with a keyring key, so anything else is not its own.
      if (!keyringCiphertext(sealed)) throw new CredentialUnreadable();
      await this.assertAvailableAsync();
      return this.opened(id, this.token(await this.openAsync(sealed), binding));
    } catch (error) {
      throw this.noting(id, sealed, error);
    }
  }

  /**
   * Decrypt with the keyring. A failure does not say why, so to pick what to tell the person the
   * keyring is asked to seal something. If it cannot, or not with the kind of key these bytes
   * name, its key was not handed over (a cancelled prompt, a locked keyring). If it can, the
   * bytes are tried once more, in case it was unlocked in between. That still proves nothing
   * about why they did not open, so `CredentialUnreadable` is only ever a diagnosis.
   */
  private async openAsync(sealed: Buffer): Promise<string> {
    const open = async () => (await this.cipher.decryptStringAsync!(sealed)).result;
    try {
      return await open();
    } catch {
      let probe: Buffer;
      try {
        probe = await this.cipher.encryptStringAsync!("orrery");
      } catch {
        throw new CredentialStorageUnavailable();
      }
      if (!probe.subarray(0, 3).equals(sealed.subarray(0, 3))) throw new CredentialStorageUnavailable();
    }
    try {
      return await open();
    } catch {
      throw new CredentialUnreadable();
    }
  }

  /**
   * The synchronous read, for callers that cannot wait (the daemon client's token source on
   * macOS and Windows). Refused where the slots are asynchronous: there it would block.
   */
  readSync(id: string, binding?: string): string | undefined {
    if (this.asynchronous) throw new Error("Credential slots on Linux are read asynchronously");
    const sealed = this.sealed(id);
    if (sealed === undefined) return undefined;
    this.assertAvailable();
    try {
      let plain: string;
      try {
        plain = this.cipher.decryptString(sealed);
      } catch {
        // The keychain says it is available, and did not open these bytes: why is not known.
        throw new CredentialUnreadable();
      }
      return this.opened(id, this.token(plain, binding));
    } catch (error) {
      throw this.noting(id, sealed, error);
    }
  }

  /** Seal `token` in slot `id`; with a `binding`, it only opens for that binding (see `plain`). */
  async write(id: string, token: string, binding?: string): Promise<void> {
    const trimmed = token.trim();
    if (!TOKEN.test(trimmed)) throw new Error("That is not an Orrery daemon credential.");
    if (binding !== undefined && (binding.length === 0 || /[\r\n]/.test(binding)))
      throw new Error("Invalid credential binding");
    const value = CredentialSlots.plain(trimmed, binding);
    let sealed: Buffer;
    if (this.asynchronous) {
      await this.assertAvailableAsync();
      try {
        sealed = await this.cipher.encryptStringAsync!(value);
      } catch {
        throw new CredentialStorageUnavailable();
      }
      // Not sealed with a keyring key (the prompt was cancelled): nothing is written.
      if (!keyringCiphertext(sealed)) throw new CredentialStorageUnavailable();
    } else {
      this.assertAvailable();
      sealed = this.cipher.encryptString(value);
    }
    this.place(this.file(id), sealed);
  }

  /**
   * Copy a slot's sealed bytes, as they are, into slot `to` of `target`: the same keychain
   * key seals both, so nothing is decrypted and the keyring is never asked. `false` when there
   * is no slot `from`. Validated like any slot when it is read.
   */
  copyTo(from: string, target: CredentialSlots, to: string): boolean {
    const sealed = this.sealed(from);
    if (sealed === undefined || sealed.length === 0) return false;
    target.place(target.file(to), sealed);
    return true;
  }

  private place(target: string, sealed: Buffer): void {
    mkdirSync(this.dir, { recursive: true, mode: 0o700 });
    const tmp = `${target}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`;
    const fd = openSync(tmp, "w", 0o600);
    try {
      writeSync(fd, sealed);
      fsyncSync(fd);
    } finally {
      closeSync(fd);
    }
    renameSync(tmp, target);
  }

  remove(id: string): void {
    this.broken.delete(id);
    rmSync(this.file(id), { force: true });
  }
}
