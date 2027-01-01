/**
 * Signing in again so that workspace files work (#2540, incubating flag `remote-files`): what the
 * app has to know and remember for it. `RemoteProfiles.renewForFiles` does it.
 *
 * A credential issued before the `files.read` permission existed (#2539) does not hold it, and
 * `orrery auth rotate` keeps it that way on purpose. So the app has the server issue another one
 * with the same preset, for the same principal, and revokes the old one.
 *
 * - **A credential whose answer never arrived is still found.** Each try is on record as a sign-in
 *   attempt like any other (`SignInAttempts`), which the next connect or try settles.
 * - **A server that cannot is asked once.** What came back without the permission is remembered
 *   here, for that server, that command line and that daemon version.
 *
 * Kept in a file of its own (`workspace-files.json`): the credential records are read with a strict
 * schema by every earlier app, which would take one with a field it does not know for none at all.
 */
import { randomBytes } from "node:crypto";
import { closeSync, fsyncSync, mkdirSync, openSync, readFileSync, renameSync, rmSync, writeSync } from "node:fs";
import { dirname } from "node:path";
import {
  type ConnectionProfile,
  type RemoteResult,
  type SshTunnel,
  TunnelRefusal,
} from "@orrery/protocol/remote-access";
import { z } from "zod";
import { type CredentialTarget, signInPreset, TargetSchema, WORKSPACE_FILES_PERMISSION } from "./remote-credentials.js";

/** The sign-in choices whose preset holds it today. `viewer`, for a read-only profile, never does. */
export function presetReadsWorkspaceFiles(profile: Pick<ConnectionProfile, "readOnly" | "owner">): boolean {
  return signInPreset(profile) !== "viewer";
}

/** What a daemon says a credential holds (`operator.discover`). */
export interface Grants {
  permissions: readonly string[];
  runs: string;
  workflows: "*" | readonly string[];
}

/**
 * Whether `next` can take the place of `held` with nobody asked: it reads workspace files, and is the
 * same in everything else. A preset can have come to hold more since `held` was issued. That is an
 * ordinary sign-in's to bring, not this one's.
 */
export function replaces(next: Grants, held: Grants): boolean {
  const scope = ({ runs, workflows }: Grants) =>
    JSON.stringify([runs, workflows === "*" ? "*" : [...workflows].sort()]);
  const given = new Set(next.permissions);
  return (
    given.delete(WORKSPACE_FILES_PERMISSION) &&
    given.size === new Set(held.permissions).size &&
    held.permissions.every((permission) => given.has(permission)) &&
    scope(next) === scope(held)
  );
}

const ProfileSchema = z
  .object({
    /** This server's command line gave no such permission while the daemon ran this version. */
    cannot: z
      .object({ target: TargetSchema, daemonVersion: z.string().max(200) })
      .strict()
      .optional(),
  })
  .strict();
type ProfileNotes = z.infer<typeof ProfileSchema>;
const NotesSchema = z.object({ version: z.literal(1), profiles: z.record(z.string(), ProfileSchema) }).strict();

const sameTarget = (a: CredentialTarget, b: CredentialTarget): boolean =>
  a.server === b.server &&
  a.hostKeys === b.hostKeys &&
  a.serverCommand === b.serverCommand &&
  a.serverConfig === b.serverConfig;

export class WorkspaceFilesNotes {
  constructor(private readonly file: string) {}

  cannot(id: string, target: CredentialTarget, daemonVersion: string): boolean {
    const known = this.read()[id]?.cannot;
    return known !== undefined && known.daemonVersion === daemonVersion && sameTarget(known.target, target);
  }

  setCannot(id: string, target: CredentialTarget, daemonVersion: string): void {
    this.publish({ ...this.read(), [id]: { cannot: { target, daemonVersion } } });
  }

  /** The profile was removed. */
  forget(id: string): void {
    const { [id]: gone, ...rest } = this.read();
    if (gone) this.publish(rest);
  }

  /** One that is missing or cannot be read remembers nothing: the server is then asked once more. */
  private read(): Record<string, ProfileNotes> {
    try {
      const parsed = NotesSchema.safeParse(JSON.parse(readFileSync(this.file, "utf8")));
      if (parsed.success) return parsed.data.profiles;
    } catch {
      // As above.
    }
    return {};
  }

  private publish(profiles: Record<string, ProfileNotes>): void {
    const text = `${JSON.stringify(NotesSchema.parse({ version: 1, profiles }))}\n`;
    mkdirSync(dirname(this.file), { recursive: true, mode: 0o700 });
    const staging = `${this.file}.${randomBytes(16).toString("hex")}.tmp`;
    const fd = openSync(staging, "wx", 0o600);
    try {
      try {
        writeSync(fd, text);
        fsyncSync(fd);
      } finally {
        closeSync(fd);
      }
      renameSync(staging, this.file);
    } catch (error) {
      rmSync(staging, { force: true });
      throw error;
    }
  }
}

/** The list holds every credential the workspace ever had, more than `SshTunnel.exec` keeps of an answer. */
const LIST_MAX_CHARS = 16 * 1024 * 1024;
const LIST_TIMEOUT_MS = 60_000;

/** Whether it is `listCommand`'s. */
export function isList(command: readonly string[]): boolean {
  return command[1] === "auth" && command[2] === "list";
}

/** A command about credentials on an open tunnel. */
export function execCredentials(
  tunnel: Pick<SshTunnel, "exec" | "execStreaming">,
  command: readonly string[],
): Promise<RemoteResult> {
  return isList(command) ? runForList(tunnel, command) : tunnel.exec(command);
}

/** `SshTunnel.exec`, for a command that may print a long answer. */
export async function runForList(
  tunnel: Pick<SshTunnel, "execStreaming">,
  command: readonly string[],
  timeoutMs = LIST_TIMEOUT_MS,
): Promise<RemoteResult> {
  const stdout: string[] = [];
  const serverLines: string[] = [];
  let size = 0;
  let stopped = false;
  const stop = () => {
    stopped = true;
    running.kill();
  };
  const running = tunnel.execStreaming(command, (stream, line) => {
    if (stopped) return;
    if (stream === "stderr") {
      if (serverLines.length < 64) serverLines.push(line.slice(0, 512));
      return;
    }
    size += line.length + 1;
    if (size > LIST_MAX_CHARS) stop();
    else stdout.push(line);
  });
  const timer = setTimeout(stop, timeoutMs);
  try {
    const exit = await running.exit;
    if (stopped || exit.kind !== "exited") throw new TunnelRefusal("ssh-failed");
    return { code: exit.code, stdout: stdout.join("\n"), serverLines };
  } finally {
    clearTimeout(timer);
  }
}
