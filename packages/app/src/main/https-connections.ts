/**
 * Saved HTTPS connections (#1646), main process only: a name, a daemon's `https://` URL (for
 * example a Linux host's tailnet ingress behind `tailscale serve`, #1644) and the credential
 * issued for this app with `orrery auth issue <principal> --preset client`.
 *
 * The connection itself is an ordinary URL connection: the saved URL preference names it, and
 * the only thing this module adds is where its credential comes from. The credential is sealed
 * with the OS keychain (`CredentialSlots`, the same sealing SSH profiles use) under
 * `<dir>/credentials/<id>.credential`; the renderer only learns whether one exists.
 *
 * A credential belongs to the server it was issued for, so it is bound to the URL: the endpoint
 * is sealed with the token and checked on every read (a slot restored or copied under another
 * connection's metadata does not open), changing a connection's URL drops it, and it is only ever
 * sent to that exact `https://` endpoint. A credential read for a connect is checked again after
 * the keychain answers and on every use, so a connection changed or forgotten meanwhile is not
 * used by a connect still pending.
 */
import { randomBytes } from "node:crypto";
import { mkdirSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { z } from "zod";
import {
  CredentialBindingMismatch,
  CredentialSlots,
  CredentialUnreadable,
  profileIdFor,
  type SecretCipher,
} from "@orrery/protocol/remote-access";
import type { DaemonTokenSource } from "../client/auth.js";
import { daemonEndpoint, type HttpsConnectionView } from "../daemon-connection.js";
import { ConnectionRefusal } from "./connection-target.js";

const CONNECTION_ID = /^[a-z0-9][a-z0-9-]{0,62}$/;
/** In a staging slot's name. A connection id never has a dash run (`profileIdFor`), so never this. */
const STAGED = "--staged-";
/** A staging slot's file, exactly: a 1-40 character id prefix, the marker, 8 hex digits. */
const STAGED_FILE = /^[a-z0-9][a-z0-9-]{0,39}--staged-[0-9a-f]{8}\.credential$/;

/** A daemon endpoint that may carry a saved credential: HTTPS, nothing secret in the URL. */
export function httpsEndpoint(value: string): string {
  let url: string;
  try {
    url = daemonEndpoint(value);
  } catch {
    throw new ConnectionRefusal("Enter an https:// URL without credentials, query parameters or fragments.");
  }
  if (new URL(url).protocol !== "https:")
    throw new ConnectionRefusal("A saved credential is only ever sent over HTTPS. Enter an https:// URL.");
  return url;
}

const HttpsConnectionSchema = z
  .object({
    id: z.string().regex(CONNECTION_ID),
    name: z.string().trim().min(1).max(80),
    url: z.string().refine((value) => {
      try {
        return httpsEndpoint(value) === value;
      } catch {
        return false;
      }
    }, "Invalid HTTPS endpoint"),
  })
  .strict();
export type HttpsConnection = z.infer<typeof HttpsConnectionSchema>;

const FileSchema = z.object({ version: z.literal(1), connections: z.array(HttpsConnectionSchema) }).strict();

/** What the renderer sends to create (`id` absent) or edit a connection. */
const InputSchema = z
  .object({
    id: z.string().regex(CONNECTION_ID).optional(),
    name: z.string().trim().min(1, "Enter a name").max(80, "Use at most 80 characters for the name"),
    url: z.string().max(2048),
  })
  .strict();

/**
 * What a pending import was started against. The file picker can stay open for minutes: the
 * credential is written only if the connection is still that one (same revision, same URL).
 */
export interface HttpsTicket {
  id: string;
  revision: number;
  url: string;
}

export class HttpsConnections {
  private readonly file: string;
  private readonly vault: CredentialSlots;
  private connections: HttpsConnection[];
  /** Bumped on every save or removal, so a pending import can tell its connection changed. */
  private readonly revisions = new Map<string, number>();
  /**
   * Bumped whenever what a connection's credential is changes: imported, forgotten, its URL
   * changed, removed. Not on a rename. A credential handed to a connect is only good while this
   * has not moved.
   */
  private readonly generations = new Map<string, number>();

  constructor(
    private readonly deps: {
      dir: string;
      cipher: SecretCipher;
      platform?: NodeJS.Platform;
      /** The connection the app is connected through right now: never edited or removed underneath it. */
      inUse?: (connection: HttpsConnection) => boolean;
    },
  ) {
    this.file = join(deps.dir, "connections.json");
    this.vault = new CredentialSlots(join(deps.dir, "credentials"), deps.cipher, deps.platform);
    this.connections = this.load();
    // Staging slots an import left behind when the app stopped mid-import: never a live credential.
    try {
      for (const name of readdirSync(join(deps.dir, "credentials")))
        if (STAGED_FILE.test(name) && !this.get(name.slice(0, -".credential".length)))
          rmSync(join(deps.dir, "credentials", name), { force: true });
    } catch {
      // No credentials yet.
    }
  }

  private load(): HttpsConnection[] {
    let text: string;
    try {
      text = readFileSync(this.file, "utf8");
    } catch {
      return [];
    }
    try {
      return FileSchema.parse(JSON.parse(text)).connections;
    } catch {
      // Never guess at a damaged file: no connections, and the file stays for the person to see.
      console.warn("Ignoring invalid saved HTTPS connections");
      return [];
    }
  }

  private persist(next: HttpsConnection[]): void {
    mkdirSync(this.deps.dir, { recursive: true, mode: 0o700 });
    const tmp = `${this.file}.${process.pid}.tmp`;
    writeFileSync(tmp, `${JSON.stringify({ version: 1, connections: next }, null, 2)}\n`, { mode: 0o600 });
    renameSync(tmp, this.file);
    this.connections = next;
  }

  private revision(id: string): number {
    return this.revisions.get(id) ?? 0;
  }

  /** Moves on every edit, credential change or removal: a watched connection reopens on it (#1811). */
  revisionOf(id: string): number {
    return this.revision(id);
  }

  private bump(id: string, credential = true): void {
    this.revisions.set(id, this.revision(id) + 1);
    if (credential) this.generations.set(id, this.generation(id) + 1);
  }

  private generation(id: string): number {
    return this.generations.get(id) ?? 0;
  }

  private view(connection: HttpsConnection): HttpsConnectionView {
    return {
      ...connection,
      hasCredential: this.vault.has(connection.id),
      ...(this.vault.unreadable(connection.id, connection.url) ? { credentialUnreadable: true as const } : {}),
    };
  }

  private assertIdle(connection: HttpsConnection, doing: string): void {
    if (this.deps.inUse?.(connection))
      throw new ConnectionRefusal(`Connect to another daemon before ${doing} the connection you are using.`);
  }

  list(): HttpsConnectionView[] {
    return this.connections.map((connection) => this.view(connection));
  }

  get(id: string): HttpsConnection | undefined {
    return this.connections.find((connection) => connection.id === id);
  }

  /** The saved connection for exactly this endpoint, if any. */
  byUrl(url: string): HttpsConnection | undefined {
    let endpoint: string;
    try {
      endpoint = daemonEndpoint(url);
    } catch {
      return undefined;
    }
    return this.connections.find((connection) => connection.url === endpoint);
  }

  save(input: unknown): HttpsConnectionView {
    const parsed = InputSchema.safeParse(input);
    if (!parsed.success) throw new ConnectionRefusal(parsed.error.issues[0]?.message ?? "Invalid connection");
    const url = httpsEndpoint(parsed.data.url);
    const { id, name } = parsed.data;
    const existing = id === undefined ? undefined : this.get(id);
    if (id !== undefined && !existing) throw new ConnectionRefusal("That connection no longer exists.");
    if (this.connections.some((other) => other.url === url && other.id !== id))
      throw new ConnectionRefusal("Another saved connection already uses that URL.");
    if (existing) {
      const moved = existing.url !== url;
      if (moved) this.assertIdle(existing, "changing the URL of");
      const next: HttpsConnection = { id: existing.id, name, url };
      // The credential was issued by the old server: never send it to the new one.
      if (moved) this.vault.remove(existing.id);
      this.persist(this.connections.map((connection) => (connection.id === existing.id ? next : connection)));
      this.bump(existing.id, moved);
      return this.view(next);
    }
    const taken = new Set(this.connections.map((connection) => connection.id));
    const created: HttpsConnection = { id: profileIdFor(name, taken), name, url };
    // A slot left behind under this id (a crash between steps) is not this connection's.
    this.vault.remove(created.id);
    this.persist([...this.connections, created]);
    this.bump(created.id);
    return this.view(created);
  }

  remove(id: string): void {
    const connection = this.get(id);
    if (!connection) return;
    this.assertIdle(connection, "removing");
    this.persist(this.connections.filter((other) => other.id !== id));
    this.vault.remove(id);
    this.bump(id);
  }

  ticket(id: string): HttpsTicket {
    const connection = this.get(id);
    if (!connection) throw new ConnectionRefusal("That connection no longer exists.");
    return { id, revision: this.revision(id), url: connection.url };
  }

  /**
   * Seal `token` as the connection's credential. Validated and never returned. Refused unless
   * the connection is still the one `ticket` names. The next connect uses it.
   */
  async importCredential(ticket: HttpsTicket, token: string): Promise<HttpsConnectionView> {
    this.importable(ticket);
    // Sealed into a staging slot of this import's own: sealing can wait on the keyring's
    // prompt, and nothing live is touched until the ticket still holds right before publishing.
    const staged = `${ticket.id.slice(0, 40)}${STAGED}${randomBytes(4).toString("hex")}`;
    try {
      try {
        // Sealed together with the exact endpoint it was issued for.
        await this.vault.write(staged, token, ticket.url);
      } catch (error) {
        throw new ConnectionRefusal(error instanceof Error ? error.message : "The credential could not be stored.");
      }
      // No await from here to the publish: the check and the swap are one step.
      const connection = this.importable(ticket);
      if (!this.vault.copyTo(staged, this.vault, ticket.id))
        throw new ConnectionRefusal("The credential could not be stored.");
      this.bump(ticket.id);
      return this.view(connection);
    } finally {
      // Only this import's own staging slot: a stale import never removes a newer one's credential.
      this.vault.remove(staged);
    }
  }

  private importable(ticket: HttpsTicket): HttpsConnection {
    const connection = this.get(ticket.id);
    if (!connection) throw new ConnectionRefusal("That connection no longer exists.");
    if (ticket.revision !== this.revision(ticket.id) || ticket.url !== connection.url)
      throw new ConnectionRefusal("The connection changed while the credential was being chosen. Import it again.");
    this.assertIdle(connection, "replacing the credential of");
    return connection;
  }

  /** Drop the connection's credential; the next connect needs a new one. */
  forgetCredential(id: string): HttpsConnectionView {
    const connection = this.get(id);
    if (!connection) throw new ConnectionRefusal("That connection no longer exists.");
    this.assertIdle(connection, "forgetting the credential of");
    this.vault.remove(id);
    this.bump(id);
    return this.view(connection);
  }

  /**
   * The credential for a connect to `url`: read (and the keychain asked) once, here, before
   * the client exists. `undefined` when no saved connection with a credential has exactly
   * that endpoint, so the URL connection keeps its usual sources.
   */
  async credentialFor(url: string): Promise<DaemonTokenSource | undefined> {
    const connection = this.byUrl(url);
    if (!connection || !this.vault.has(connection.id)) return undefined;
    const { id } = connection;
    const endpoint = connection.url;
    const generation = this.generation(id);
    /** The connection is still the one read for: same endpoint, same credential. */
    const current = () => {
      const now = this.get(id);
      if (!now || now.url !== endpoint || this.generation(id) !== generation)
        throw new ConnectionRefusal("The saved HTTPS connection changed while connecting. Connect again.");
    };
    let token: string | undefined;
    try {
      token = await this.vault.read(id, endpoint);
    } catch (error) {
      if (error instanceof CredentialBindingMismatch) throw new ConnectionRefusal(error.message);
      if (error instanceof CredentialUnreadable)
        throw new ConnectionRefusal(
          `The credential saved for ${connection.name} could not be read from this computer's keychain. Connect again to retry, or import it again.`,
        );
      throw error;
    }
    // The keychain can take its time (a prompt on Linux): check again before anything uses it.
    current();
    if (token === undefined) return undefined;
    const credential = token;
    return {
      read: () => {
        current();
        return credential;
      },
      refresh: () => false,
    };
  }
}
