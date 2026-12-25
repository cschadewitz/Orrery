/**
 * Whether the app's sign-in may read files in a run's workspace, and signing in again when it may
 * not yet (#2540): when that is tried. How is `RemoteProfiles.renewForFiles`.
 *
 * It is tried once for each connection, when it is up, and only on one through a saved SSH profile
 * whose daemon lists the two file methods. A daemon that started again is another connection; a
 * stream that dropped and came back is not. While the connection is being changed, or the server or
 * the app updated, nothing is tried; `check` is called again when that is over.
 */
import { FILE_METHODS, discoveredPermissions, OperatorDiscoverySchema } from "@orrery/protocol";
import type { DaemonClient } from "../../client/daemon-client.js";
import type { DaemonTargetSnapshot } from "../../daemon-connection.js";
import { WORKSPACE_FILES_PERMISSION } from "../remote-credentials.js";
import type { FilesRenewal, FilesRenewalContext } from "../remote-profiles.js";
import type { WorkspaceRight } from "./remote-files.js";

export interface WorkspaceAccessDeps {
  target(): DaemonTargetSnapshot;
  client(): DaemonClient;
  methods(): readonly string[] | undefined;
  /** The push stream of the connection is up. */
  up(): boolean;
  /** Nothing is changing the connection, or updating or restarting the server or the app. */
  steady(): boolean;
  /** `hello.orreryVersion`, once a hello was answered. */
  daemonVersion(): string | undefined;
  renew(profile: string, context: FilesRenewalContext): Promise<FilesRenewal>;
  /** Move the push stream of this client to the credential its profile has now. */
  handOver(client: DaemonClient): Promise<boolean>;
  /** A line for the app's log. */
  log(line: string): void;
}

/** How long a page waits for a sign-in before it says what it knows. It asks again when the stream comes back. */
const PAGE_WAITS_MS = 20_000;
const ASK_TIMEOUT_MS = 15_000;

export class WorkspaceAccess implements WorkspaceRight {
  signIns = 0;
  /** The connection it was last tried on. */
  private tried: number | undefined;
  private trying: Promise<void> | undefined;

  constructor(private readonly deps: WorkspaceAccessDeps) {}

  /** The connection may have come up, or may be free again. */
  check(): void {
    const { deps } = this;
    const { epoch, profile, identity } = deps.target();
    const daemonVersion = deps.daemonVersion();
    if (this.trying || this.tried === epoch || !profile || !identity || daemonVersion === undefined) return;
    if (!deps.up() || !deps.steady() || !FILE_METHODS.every((method) => deps.methods()?.includes(method))) return;
    this.tried = epoch;
    const client = deps.client();
    this.trying = deps
      .renew(profile.id, {
        daemonVersion,
        mayGoOn: () => deps.steady() && deps.target().epoch === epoch,
        handOver: () => deps.handOver(client),
      })
      .then(
        (outcome) => {
          if (outcome !== "renewed") return;
          this.signIns += 1;
          deps.log(`Signed in again to SSH profile ${profile.id}, so that it may read workspace files`);
        },
        // Not tried after all: the app is closing, or being replaced.
        () => undefined,
      )
      .finally(() => {
        this.trying = undefined;
        // Another connection may have come up meanwhile.
        this.check();
      });
  }

  async held(): Promise<boolean | undefined> {
    this.check();
    if (this.trying) await Promise.race([this.trying, new Promise((done) => setTimeout(done, PAGE_WAITS_MS).unref())]);
    try {
      const found = await this.deps
        .client()
        .call("operator.discover", {}, OperatorDiscoverySchema, true, AbortSignal.timeout(ASK_TIMEOUT_MS), false);
      return discoveredPermissions(found).includes(WORKSPACE_FILES_PERMISSION);
    } catch {
      return undefined;
    }
  }
}
