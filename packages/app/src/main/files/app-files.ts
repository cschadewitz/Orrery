/**
 * Remote files as the app holds them (#2537): the current connection as they see it, the cache in
 * the app's data folder, and when a connection's files are deleted from it. `index.ts` makes one,
 * and tells it what happened; nothing here throws at it. With the `remote-files` flag off it makes
 * one only for a folder that is already there, and opens nothing through it: files that were kept
 * must still go when they would with the flag on.
 *
 * What only one connection held goes when that connection is removed or replaced, when its
 * credential is removed or replaced, when its host key is reset, and when its daemon refuses the
 * credential; and with it what is remembered of the connection, so nothing of it opens offline
 * either (#2546).
 *
 * Files are fetched ahead (`ahead.ts`) and open offline only for a connection to another machine:
 * those of a daemon on this computer are here already, and a second copy would only take space.
 */
import {
  ARTIFACTS_LIST_METHOD,
  discoveredPermissions,
  FILE_METHODS,
  OperatorDiscoverySchema,
  type DaemonNotification,
} from "@orrery/protocol";
import type { ConnectionProfile } from "@orrery/protocol/remote-access";
import type { DaemonClient } from "../../client/daemon-client.js";
import type { DaemonTargetSnapshot } from "../../daemon-connection.js";
import { FILE_SPACE_DEFAULT_BYTES } from "../../preferences/schema.js";
import { FetchAhead } from "./ahead.js";
import { FileCache, type FileCacheOptions } from "./cache.js";
import { LOCAL_HOLDER, profileHolder, targetHolder, urlHolder } from "./holders.js";
import { RemoteFiles, type FilesConnection, type RemoteFilesOptions } from "./remote-files.js";
import { WORKSPACE_FILES_PERMISSION } from "../remote-credentials.js";
import { WorkspaceAccess, type WorkspaceAccessDeps } from "./workspace-access.js";

export interface AppFilesDeps extends Required<Pick<FileCacheOptions, "dir" | "write" | "onError">> {
  target(): DaemonTargetSnapshot;
  /** The app's grant on the daemon (`connection-state.ts`): `undefined` after a refusal. */
  authority(): number | undefined;
  client(): DaemonClient;
  /** `hello.methods`, once a hello was answered. */
  methods(): readonly string[] | undefined;
  /** `hello.fileFields`. */
  fileFields?(): readonly string[] | undefined;
  profile(id: string): ConnectionProfile | undefined;
  /** Every saved profile and URL. */
  saved(): { profiles: readonly ConnectionProfile[]; urls: readonly string[] };
  /** The app holds the daemon to be away (`connection-state.ts`): it is not asked first. */
  offline?(): boolean;
  /** The computer runs on battery. */
  onBattery?(): boolean;
  /** How much the cache may hold. Absent: `FILE_SPACE_DEFAULT_BYTES`. */
  cacheBytes?: number | undefined;
  onChecked?: RemoteFilesOptions["onChecked"];
  pace?: RemoteFilesOptions["pace"];
  /** The flag is off: files are only deleted. Nothing is fetched ahead and no sign-in is renewed. */
  removesOnly?: boolean;
  /** Signing in again so that workspace files work (#2540). */
  signIn?: Omit<WorkspaceAccessDeps, "target" | "client" | "methods">;
}

export class AppFiles {
  readonly files: RemoteFiles;
  private readonly cache: FileCache;
  private readonly fetchAhead: FetchAhead;
  private readonly access: WorkspaceAccess | undefined;
  private cacheBytes: number;
  private started = false;
  /** The run each window shows. */
  private readonly shown = new Map<number, string>();

  constructor(private readonly deps: AppFilesDeps) {
    this.cacheBytes = deps.cacheBytes ?? FILE_SPACE_DEFAULT_BYTES;
    this.cache = new FileCache({ ...deps, maxBytes: this.cacheBytes });
    this.access =
      deps.signIn && !deps.removesOnly
        ? new WorkspaceAccess({
            ...deps.signIn,
            target: () => deps.target(),
            client: () => deps.client(),
            methods: () => deps.methods(),
          })
        : undefined;
    this.files = new RemoteFiles({
      cache: this.cache,
      connection: () => this.connection(),
      workspaceRight: this.access,
      ...(deps.onChecked ? { onChecked: deps.onChecked } : {}),
      ...(deps.pace ? { pace: deps.pace } : {}),
    });
    this.fetchAhead = new FetchAhead({
      connection: () => {
        const now = this.started && !deps.removesOnly ? this.connection() : undefined;
        const served = [...FILE_METHODS, ARTIFACTS_LIST_METHOD].every((method) => now?.methods?.includes(method));
        return now && served && !now.offline && now.holder !== LOCAL_HOLDER ? now : undefined;
      },
      fetch: (ref, maxBytes) => this.files.ahead(ref, maxBytes),
      idle: (work) => this.files.idle(work),
      shown: (runId) => [...this.shown.values()].includes(runId),
      cacheBytes: () => this.cacheBytes,
      onBattery: () => deps.onBattery?.() ?? false,
    });
  }

  private connection(): (FilesConnection & { client: DaemonClient }) | undefined {
    const { deps } = this;
    const authority = deps.authority();
    const holder = this.holder();
    if (authority === undefined || holder === undefined) return undefined;
    const { epoch, identity } = deps.target();
    return {
      generation: `${epoch}:${authority}`,
      holder,
      client: deps.client(),
      methods: deps.methods(),
      fields: deps.fileFields?.(),
      offline: deps.offline?.() ?? false,
      workspaceId: holder === LOCAL_HOLDER ? undefined : identity?.workspaceId,
    };
  }

  /** Ordinary startup is allowed: from here on the cache may be read and changed. */
  start(): void {
    this.started = true;
    this.savedChanged();
    this.access?.check();
  }

  /** The target or the app's authority on it changed. */
  connectionChanged(): void {
    this.reachabilityChanged();
    if (this.deps.authority() === undefined) this.forget(this.holder());
    const now = this.connection();
    const workspaceId = now?.workspaceId;
    if (now && workspaceId !== undefined) this.tidy(() => this.cache.rememberOnly(now.holder, workspaceId));
    this.savedChanged();
  }

  /** The daemon went away or came back. */
  reachabilityChanged(): void {
    this.files.connectionChanged();
    if (this.started) this.access?.check();
    this.fetchAhead.wake();
  }

  /** What kept the connection from being `steady` may be over. */
  updateEnded(): void {
    if (this.started) this.access?.check();
  }

  /** A frame of the push stream of the daemon on screen. */
  notified(notification: DaemonNotification): void {
    this.fetchAhead.notified(notification);
  }

  /** `window.orrery.files.workspaces`: whether the credential holds the workspace grant (#2539). */
  async workspaces(): Promise<boolean> {
    // After any signing in again (#2540): a page asks once, and would keep the answer from before it.
    const held = await this.access?.held();
    if (held !== undefined) return held;
    const found = await this.deps.client().call("operator.discover", {}, OperatorDiscoverySchema, false);
    return discoveredPermissions(found).includes(WORKSPACE_FILES_PERMISSION);
  }

  /** The run this window shows now, or `null` for none. */
  showing(window: number, runId: string | null): void {
    if (runId === null) this.shown.delete(window);
    else this.shown.set(window, runId);
  }

  /** The window closed, or left the page it showed. */
  windowGone(window: number): void {
    this.shown.delete(window);
    this.files.windowGone(window);
  }

  /** The person chose how much space the files may take. A lower one deletes now. */
  setCacheBytes(bytes: number = FILE_SPACE_DEFAULT_BYTES): void {
    if (bytes === this.cacheBytes) return;
    this.cacheBytes = bytes;
    this.tidy(() => this.cache.setMaxBytes(bytes));
    this.fetchAhead.wake();
  }

  usedBytes(): Promise<number> {
    return this.cache.usedBytes();
  }

  /** Deletes the files, and leaves out what was still to be fetched ahead. Answers what is left. */
  async clear(): Promise<number> {
    this.fetchAhead.drop();
    await this.cache.clear();
    return this.cache.usedBytes();
  }

  /** Profiles or URLs were saved or removed: the files of those no longer there go. */
  savedChanged(): void {
    this.tidy(async () => {
      const { profiles, urls } = this.deps.saved();
      const current = this.holder();
      await this.cache.keepOnly(
        new Set([LOCAL_HOLDER, ...profiles.map(profileHolder), ...urls.map(urlHolder), ...(current ? [current] : [])]),
      );
    });
  }

  /** The profile's credential was removed or replaced, or its server refused it. */
  forgetProfile(id: string): void {
    const profile = this.deps.profile(id);
    if (profile) this.forget(profileHolder(profile));
  }

  /** The URL's credential was removed or replaced, or its daemon refused it. */
  forgetUrl(url: string): void {
    this.forget(urlHolder(url));
  }

  close(): Promise<void> {
    this.fetchAhead.drop();
    return this.files.close();
  }

  private holder(): string | undefined {
    return targetHolder(this.deps.target(), (id) => this.deps.profile(id));
  }

  private forget(holder: string | undefined): void {
    if (holder) this.tidy(() => this.cache.forget(holder));
  }

  private tidy(work: () => Promise<void>): void {
    if (!this.started) return;
    work().catch((error: unknown) => this.deps.onError("Files on this computer were not deleted", error));
  }
}
