/**
 * Remote files as the app holds them (#2537): the current connection as they see it, the cache in
 * the app's data folder, and when a connection's files are deleted from it. `index.ts` makes one,
 * and tells it what happened; nothing here throws at it. With the `remote-files` flag off it makes
 * one only for a folder that is already there, and opens nothing through it: files that were kept
 * must still go when they would with the flag on.
 *
 * What only one connection held goes when that connection is removed or replaced, when its
 * credential is removed or replaced, when its host key is reset, and when its daemon refuses the
 * credential.
 */
import type { ConnectionProfile } from "@orrery/protocol/remote-access";
import type { DaemonClient } from "../../client/daemon-client.js";
import type { DaemonTargetSnapshot } from "../../daemon-connection.js";
import { FileCache, type FileCacheOptions } from "./cache.js";
import { LOCAL_HOLDER, profileHolder, targetHolder, urlHolder } from "./holders.js";
import { RemoteFiles } from "./remote-files.js";

export interface AppFilesDeps extends Required<Pick<FileCacheOptions, "dir" | "write" | "onError">> {
  target(): DaemonTargetSnapshot;
  /** The app's grant on the daemon (`connection-state.ts`): `undefined` after a refusal. */
  authority(): number | undefined;
  client(): DaemonClient;
  /** `hello.methods`, once a hello was answered. */
  methods(): readonly string[] | undefined;
  profile(id: string): ConnectionProfile | undefined;
  /** Every saved profile and URL. */
  saved(): { profiles: readonly ConnectionProfile[]; urls: readonly string[] };
}

export class AppFiles {
  readonly files: RemoteFiles;
  private readonly cache: FileCache;
  private started = false;

  constructor(private readonly deps: AppFilesDeps) {
    this.cache = new FileCache(deps);
    this.files = new RemoteFiles({
      cache: this.cache,
      connection: () => {
        const authority = deps.authority();
        const holder = this.holder();
        if (authority === undefined || holder === undefined) return undefined;
        const generation = `${deps.target().epoch}:${authority}`;
        return { generation, holder, client: deps.client(), methods: deps.methods() };
      },
    });
  }

  /** Ordinary startup is allowed: from here on the cache may be read and changed. */
  start(): void {
    this.started = true;
    this.savedChanged();
  }

  /** The target or the app's authority on it changed. */
  connectionChanged(): void {
    this.files.connectionChanged();
    if (this.deps.authority() === undefined) this.forget(this.holder());
    this.savedChanged();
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

  /** The profile's credential was removed, or its server refused it. */
  forgetProfile(id: string): void {
    const profile = this.deps.profile(id);
    if (profile) this.forget(profileHolder(profile));
  }

  /** The URL's credential was removed, or its daemon refused it. */
  forgetUrl(url: string): void {
    this.forget(urlHolder(url));
  }

  close(): Promise<void> {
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
    work().catch((error: unknown) => this.deps.onError("Files of a removed connection were not deleted", error));
  }
}
