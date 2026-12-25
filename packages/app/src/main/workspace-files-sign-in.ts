/**
 * Signing in again so that workspace files work (#2540, incubating flag `remote-files`): what the
 * app has to know and remember for it. `RemoteProfiles.renewForFiles` does it.
 *
 * A credential issued before the `files.read` permission existed (#2539) does not hold it, and
 * `orrery auth rotate` keeps it that way on purpose. So the app has the server issue another one
 * with the same preset, for the same principal, and revokes the old one.
 *
 * - **A credential whose id never arrived is still found.** The server can issue one and the
 *   connection can end before the app hears of it. So each try is written down before the server is
 *   asked, with a label of its own: random, used once, and known to nobody but this app and the
 *   server it asked. The next try looks that label up in the server's own list and revokes what
 *   carries it. A credential is never picked by its principal, its age or a label that people read.
 * - **A server that cannot is asked once.** What came back without the permission is remembered
 *   for that server, that command line and that daemon version.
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
import {
  CREDENTIAL_ID,
  type CredentialTarget,
  credentialLabel,
  newSlotId,
  signInPreset,
  TargetSchema,
  WORKSPACE_FILES_PERMISSION,
} from "./remote-credentials.js";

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

/** Whether `next` can take the place of `held`: it reads workspace files, the scope is the same and nothing is lost. */
export function replaces(next: Grants, held: Grants): boolean {
  const scope = ({ runs, workflows }: Grants) =>
    JSON.stringify([runs, workflows === "*" ? "*" : [...workflows].sort()]);
  return (
    next.permissions.includes(WORKSPACE_FILES_PERMISSION) &&
    held.permissions.every((permission) => next.permissions.includes(permission)) &&
    scope(next) === scope(held)
  );
}

const AttemptSchema = z
  .object({
    /** The label it asked the server to issue under: this try's alone. */
    label: z.string().max(200),
    principal: z.string().max(64),
    target: TargetSchema,
    startedAt: z.string().datetime({ offset: true }),
    /** Once the app has it: the credential the server issued. */
    credentialId: z.string().regex(CREDENTIAL_ID).optional(),
  })
  .strict();
export type Attempt = z.infer<typeof AttemptSchema>;

const ProfileSchema = z
  .object({
    attempts: z.array(AttemptSchema).max(64).optional(),
    /** This server's command line gave no such permission while the daemon ran this version. */
    cannot: z
      .object({ target: TargetSchema, daemonVersion: z.string().max(200) })
      .strict()
      .optional(),
  })
  .strict();
type ProfileNotes = z.infer<typeof ProfileSchema>;
const NotesSchema = z.object({ version: z.literal(1), profiles: z.record(z.string(), ProfileSchema) }).strict();

/** Tries that nobody could follow up on. With this many, nothing more is issued. */
const MAX_ATTEMPTS = 8;
/** How long a request that the app lost may still reach the server's credentials. */
const STILL_ARRIVING_MS = 10 * 60_000;

export function newAttempt(
  profile: ConnectionProfile,
  principal: string,
  target: CredentialTarget,
  now: number,
): Attempt {
  return {
    label: `${credentialLabel(profile)}.${newSlotId()}`,
    principal,
    target,
    startedAt: new Date(now).toISOString(),
  };
}

/** The label is not in the server's list: whether the request may still be on its way there. */
export function mayStillArrive(attempt: Attempt, now: number): boolean {
  return now - Date.parse(attempt.startedAt) < STILL_ARRIVING_MS;
}

const sameTarget = (a: CredentialTarget, b: CredentialTarget): boolean =>
  a.server === b.server &&
  a.hostKeys === b.hostKeys &&
  a.serverCommand === b.serverCommand &&
  a.serverConfig === b.serverConfig;

export class WorkspaceFilesNotes {
  constructor(
    private readonly file: string,
    /** How long an issued credential lives: a try older than that has left nothing behind. */
    private readonly ttlMs: () => number,
    private readonly now: () => number,
  ) {}

  attempts(id: string): Attempt[] {
    const oldest = this.now() - this.ttlMs();
    return (this.read()[id]?.attempts ?? []).filter(({ startedAt }) => Date.parse(startedAt) > oldest);
  }

  /** Writes the try down. `false`: there are too many that nobody could follow up on. Throws when it is not kept. */
  begin(id: string, attempt: Attempt): boolean {
    const attempts = this.attempts(id);
    if (attempts.length >= MAX_ATTEMPTS) return false;
    this.write(id, { attempts: [...attempts, attempt] });
    return true;
  }

  /** The credential of a try is the one with this id. */
  issued(id: string, label: string, credentialId: string): void {
    this.write(id, {
      attempts: this.attempts(id).map((attempt) => (attempt.label === label ? { ...attempt, credentialId } : attempt)),
    });
  }

  /** Nothing is left to find of this try. */
  end(id: string, label: string): void {
    this.write(id, { attempts: this.attempts(id).filter((attempt) => attempt.label !== label) });
  }

  cannot(id: string, target: CredentialTarget, daemonVersion: string): boolean {
    const known = this.read()[id]?.cannot;
    return known !== undefined && known.daemonVersion === daemonVersion && sameTarget(known.target, target);
  }

  setCannot(id: string, target: CredentialTarget, daemonVersion: string): void {
    this.write(id, { cannot: { target, daemonVersion } });
  }

  /** The profile was removed. */
  forget(id: string): void {
    const { [id]: gone, ...rest } = this.read();
    if (gone) this.publish(rest);
  }

  /** One that is missing or cannot be read remembers nothing: a lost try's credential ends when it expires. */
  private read(): Record<string, ProfileNotes> {
    try {
      const parsed = NotesSchema.safeParse(JSON.parse(readFileSync(this.file, "utf8")));
      if (parsed.success) return parsed.data.profiles;
    } catch {
      // As above.
    }
    return {};
  }

  private write(id: string, change: ProfileNotes): void {
    const profiles = this.read();
    const { attempts, cannot } = { ...profiles[id], ...change };
    const { [id]: _before, ...rest } = profiles;
    const notes = { ...(attempts?.length ? { attempts } : {}), ...(cannot ? { cannot } : {}) };
    this.publish(Object.keys(notes).length ? { ...rest, [id]: notes } : rest);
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

const ListedSchema = z.array(
  z.object({ id: z.string(), principal: z.string(), label: z.string().optional(), revokedAt: z.string().optional() }),
);

/** The live credentials in `orrery auth list --json` that carry exactly this label, for this principal. Throws when it is no list. */
export function issuedUnder(listed: RemoteResult, { label, principal }: Attempt): string[] {
  if (listed.code !== 0) throw new Error("The server did not list its credentials");
  return ListedSchema.parse(JSON.parse(listed.stdout))
    .filter((credential) => credential.label === label && credential.principal === principal && !credential.revokedAt)
    .map(({ id }) => id)
    .filter((id) => CREDENTIAL_ID.test(id));
}

/** The list holds every credential the workspace ever had, more than `SshTunnel.exec` keeps of an answer. */
const LIST_MAX_CHARS = 16 * 1024 * 1024;
const LIST_TIMEOUT_MS = 60_000;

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
