/**
 * Linked daemons (#1898, protocol 2.89; incubating flag `coordinator`): the remote daemons this
 * daemon's coordinator reaches, as `coordinator.daemons.list` and the coordinator's `list_daemons`
 * tool report them.
 *
 * A linked daemon is an id in `coordinator.linkedDaemons`: a `remotes[]` entry enrolled for the
 * coordinator (`orrery remote enroll <id> --coordinator`, or Settings), whose own daemon issued this
 * workspace's coordinator a `coordinator` preset credential over the pinned ssh (#1897). It is never
 * a peer-collaboration peer, and nothing here adds authority: every read it answers is checked there
 * against that credential, by the remote's own guard.
 *
 * Each probe makes one connection and asks two things on it, in order, refusing at the first
 * check that fails and asking nothing after it:
 *
 * 1. Before ssh starts, and so before any credential is sent: the id is a configured remote that
 *    can be dialled as configured; no enrollment of it is under way; its coordinator record is on
 *    file, readable and its own; the configured route is the enrolled one; this workspace is the one
 *    it was enrolled for (`coordinator-<this workspace id>`); the daemon there has not answered as
 *    another workspace since that enrollment; the credential has not expired; and the credential the
 *    record names is on file, in its own generation file, and is that credential.
 * 2. The tunnel is pinned-only and expects the enrolled host keys, so no byte, the bearer least of
 *    all, reaches a host whose key is not the enrolled one. On one connection (`onOneConnection`, so
 *    what `hello` proved holds for the call after it): `hello` must speak a protocol this daemon
 *    reaches and name the enrolled workspace, and `operator.discover` must name the same workspace
 *    and the enrolled principal, with exactly the `coordinator` preset's reads and no method beyond
 *    them (`checkCoordinatorAuthority`, as enrollment proves it). A daemon that names another
 *    workspace is remembered as such and not dialled again until it is enrolled again.
 *
 * Reuse is bound. A probe is reused (while younger than `freshMs`, or while it is still running) only
 * by a list whose local checks, run first every time, find the same binding in force: the id still
 * in `coordinator.linkedDaemons`, the same `remotes[]` entry, enrollment record, workspace and
 * credential, and a credential not yet expired. When a probe ends the local checks run again, and a
 * probe whose binding is no longer the one in force is discarded, never shown; a daemon no longer
 * linked by then has no row at all. `lastHeardAt` is likewise kept per binding.
 *
 * The binding is checked again on the connection too: once the tunnel is open, and before each
 * authenticated call on it, the local checks run again and must find the binding the probe was made
 * under. If they do not (the daemon was unlinked, or its route, enrollment, credential or this
 * workspace changed while the connection was being set up), the probe stops there and the
 * credential it holds is not sent.
 *
 * Fail closed. A row is `reachable` only after a probe in which every check passed; a lost
 * connection, a timeout, a refusal or an answer that does not parse makes it unreachable with no
 * tools, keeping only when it was last heard. Nothing is guessed from an earlier answer.
 *
 * Remote content is data. Of what a daemon answers, only validated ids (its target), its protocol
 * numbers and a version-shaped `orreryVersion` are kept; its tools are this daemon's own registry
 * names, chosen by the methods and collections it advertises; a refusal is reported by this daemon's
 * own words and, at most, the remote's error code. No text a remote wrote reaches the model.
 */
import { createHash } from "node:crypto";
import type { Duplex } from "node:stream";
import { OrreryError, type RemoteDaemonSpec } from "@orrery/core";
import {
  daemonRelation,
  discoveredOperations,
  formatProtocolVersion,
  HelloResultSchema,
  helloOffer,
  LINKED_DAEMON_VERSION,
  OPERATOR_TOOLS,
  OperatorDiscoverySchema,
  type CoordinatorDaemonView,
  type LinkedDaemonProblem,
  type OperatorDiscovery,
} from "@orrery/protocol";
import { SshTunnel, TunnelRefusal } from "@orrery/protocol/remote-access";
import {
  checkCoordinatorAuthority,
  credentialIdOf,
  enrollmentFile,
  enrollmentInProgress,
  readEnrollment,
  readIssuedToken,
  routeOf,
  sameRoute,
  tailnetDial,
  type Enrollment,
} from "../delegation/enrollment.js";
import { RemoteDaemonClient, RemoteFault, RemoteUnreachable } from "../delegation/remote-client.js";
import { remoteFiles, remoteProfile } from "../delegation/index.js";
import { withinCoordinatorReads } from "./gateway.js";

/** What a probe needs of a tunnel: the shared `SshTunnel`'s surface, or a test's stand-in. */
export interface LinkedDaemonTunnel {
  open(): Promise<unknown>;
  connect(): Duplex;
  close(): Promise<void>;
}

export interface LinkedDaemonsOptions {
  configDir: string;
  /** `coordinator.linkedDaemons` and the `remotes[]` in force, read at each probe. */
  config: () => { linked: readonly string[]; remotes: readonly RemoteDaemonSpec[] };
  /** This daemon's workspace id: a linked daemon's credential answers for `coordinator-<it>`. */
  workspaceId: () => Promise<string>;
  /** Per-call limit on the linked daemon's answers. Default 10 s. */
  timeoutMs?: number;
  /** A probe this young answers again, so a burst of lists makes one connection. Default 10 s. */
  freshMs?: number;
  /** Test seam: the tunnel for a remote (pinned-only, expecting the enrolled keys). */
  tunnel?: (remote: RemoteDaemonSpec, enrollment: Enrollment) => LinkedDaemonTunnel;
  now?: () => number;
}

/** What one probe found. */
interface Probe {
  at: number;
  reachable: boolean;
  target?: OperatorDiscovery["target"];
  protocol?: { major: number; minor: number };
  orreryVersion?: string;
  tools: string[];
  credentialExpiresAt?: string;
  problem?: { reason: LinkedDaemonProblem; message: string };
}

/** `current()`'s answer for an id `coordinator.linkedDaemons` no longer names. */
const UNLINKED = Symbol("unlinked");

/** A refusal or failure, in this daemon's words. */
class Refused extends Error {
  constructor(
    readonly reason: LinkedDaemonProblem,
    message: string,
  ) {
    super(message);
  }
}

/** A remote's error code, only when it is code-shaped. */
function codeOf(error: RemoteFault): string {
  return /^[A-Z_]{1,64}$/.test(error.code) ? error.code : "an error";
}

/**
 * The coordinator's read tools a linked daemon offers: those whose method its `hello.methods` lists
 * and this credential's discovery permits, whose collection it serves, and whose grants are within
 * the coordinator's reads as this release defines them. Never `list_daemons`: a linked daemon cannot
 * lead the coordinator to a third one.
 */
export function linkedDaemonTools(
  hello: { methods?: readonly string[] | undefined },
  discovery: OperatorDiscovery,
): string[] {
  const listed = new Set(hello.methods ?? []);
  const permitted = new Set(discoveredOperations(discovery));
  return OPERATOR_TOOLS.filter(
    (tool) =>
      tool.effect === "read" &&
      (tool.audience === "all" || tool.audience === "coordinator") &&
      tool.operation !== "daemons" &&
      withinCoordinatorReads(tool) &&
      listed.has(tool.method) &&
      permitted.has(tool.method) &&
      (!tool.collection || discovery.collections.includes(tool.collection)),
  ).map((tool) => tool.name);
}

/**
 * Everything a probe was made under, as checked locally just before it: the `remotes[]` entry (so
 * its route), the coordinator enrollment record (route, host keys, workspace, principal, credential
 * id, enrollment time, credential file and expiry), this workspace's id and a fingerprint of the
 * credential on file. A probe answers only for the binding it was made under.
 */
function bindingOf(remote: RemoteDaemonSpec, record: Enrollment, workspaceId: string, token: string): string {
  return JSON.stringify({
    remote,
    record,
    workspaceId,
    credential: createHash("sha256").update(token).digest("hex"),
  });
}

/** The local checks passed: what a probe is made with, and the binding it answers for. */
interface Checked {
  remote: RemoteDaemonSpec;
  record: Enrollment;
  token: string;
  profile: ReturnType<typeof remoteProfile>;
  binding: string;
}

export class LinkedDaemons {
  /** Each daemon's last probe, with the binding it was made under: reused only under that binding. */
  private readonly probes = new Map<string, { binding: string; probe: Probe }>();
  /** When each daemon last answered every check, under which binding: shown only under that one. */
  private readonly heard = new Map<string, { binding: string; at: number }>();
  /** The probe running for each daemon, and its binding: shared only by a list under that binding. */
  private readonly inFlight = new Map<string, { binding: string; probe: Promise<Probe> }>();
  /**
   * Enrollments whose daemon answered as another workspace: `<id>` to the enrollment's credential
   * id and time. Not dialled again while the record is that one.
   */
  private readonly otherWorkspace = new Map<string, string>();

  constructor(private readonly options: LinkedDaemonsOptions) {}

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  /**
   * Every configured linked daemon, probed now (or within `freshMs`), in configuration order. An id
   * no longer in `coordinator.linkedDaemons` when its row is decided has no row.
   */
  async list(): Promise<CoordinatorDaemonView[]> {
    const ids = [...new Set(this.options.config().linked)];
    const rows = await Promise.all(ids.map((id) => this.row(id)));
    return rows.filter((row): row is CoordinatorDaemonView => row !== undefined);
  }

  /** Whether `coordinator.linkedDaemons` names the id now. */
  private isLinked(id: string): boolean {
    return this.options.config().linked.includes(id);
  }

  /** The id's `remotes[]` entry as configured now. */
  private remoteOf(id: string): RemoteDaemonSpec | undefined {
    return this.options.config().remotes.find((r) => r.id === id);
  }

  private view(
    id: string,
    remote: RemoteDaemonSpec | undefined,
    probe: Probe,
    binding?: string,
  ): CoordinatorDaemonView {
    const heard = this.heard.get(id);
    const heardAt = heard && binding !== undefined && heard.binding === binding ? heard.at : undefined;
    return {
      id,
      name: (remote?.name ?? id).slice(0, 200),
      link: "dial",
      reachable: probe.reachable,
      ...(heardAt !== undefined ? { lastHeardAt: new Date(heardAt).toISOString() } : {}),
      checkedAt: new Date(probe.at).toISOString(),
      ...(probe.target ? { target: probe.target } : {}),
      ...(probe.protocol ? { protocol: probe.protocol } : {}),
      ...(probe.orreryVersion ? { orreryVersion: probe.orreryVersion } : {}),
      ...(probe.credentialExpiresAt ? { credentialExpiresAt: probe.credentialExpiresAt } : {}),
      tools: probe.reachable ? probe.tools : [],
      ...(probe.problem ? { problem: probe.problem } : {}),
    };
  }

  /** A probe that went no further than the local checks. */
  private refusal(error: Refused, expiry?: string): Probe {
    return {
      at: this.now(),
      reachable: false,
      tools: [],
      ...(expiry ? { credentialExpiresAt: expiry } : {}),
      problem: { reason: error.reason, message: error.message.slice(0, 500) },
    };
  }

  /**
   * The local checks, now: the binding in force, the refusal to show instead, or `unlinked` when
   * `coordinator.linkedDaemons` no longer names the id (it has no row then).
   */
  private async current(id: string): Promise<Checked | Probe | typeof UNLINKED> {
    if (!this.isLinked(id)) return UNLINKED;
    const remote = this.remoteOf(id);
    try {
      return await this.checkLocally(id, remote);
    } catch (error) {
      return this.refusal(
        error instanceof Refused ? error : new Refused("unreachable", `Linked daemon ${id} could not be read.`),
      );
    }
  }

  /**
   * One row. The local checks run first, every time, so a probe is only ever reused (fresh, or
   * already running) under the binding they find in force now, and never once its credential has
   * expired. When a probe ends, the checks run again: a probe whose binding is no longer the one in
   * force is discarded, never shown, and one probe is made under the new binding; should that one
   * be overtaken too, the row is unreachable and says so. A daemon unlinked meanwhile has no row.
   */
  private async row(id: string): Promise<CoordinatorDaemonView | undefined> {
    for (let attempt = 0; ; attempt++) {
      const checked = await this.current(id);
      if (checked === UNLINKED) return undefined;
      if (!("binding" in checked)) return this.view(id, this.remoteOf(id), checked);
      const { binding } = checked;
      const last = this.probes.get(id);
      if (last && last.binding === binding && this.fresh(last.probe, checked.record))
        return this.view(id, checked.remote, last.probe, binding);
      const probe = await this.probe(id, checked);
      const after = await this.current(id);
      if (after === UNLINKED) return undefined;
      if (!("binding" in after)) return this.view(id, this.remoteOf(id), after);
      if (after.binding === binding) return this.view(id, after.remote, probe, binding);
      if (attempt >= 1)
        return this.view(
          id,
          after.remote,
          this.refusal(
            new Refused(
              "unreachable",
              `The configuration, enrollment or credential of ${id} changed while it was being read; nothing it said is used.`,
            ),
            after.record.expiresAt,
          ),
          after.binding,
        );
    }
  }

  /** A probe is reused while it is younger than `freshMs` and its credential has not expired. */
  private fresh(probe: Probe, record: Enrollment): boolean {
    const now = this.now();
    if (now - probe.at >= (this.options.freshMs ?? 10_000)) return false;
    return record.expiresAt === undefined || Date.parse(record.expiresAt) > now;
  }

  /** The probe running under this binding, or a new one; a probe under another binding is not shared. */
  private probe(id: string, checked: Checked): Promise<Probe> {
    const running = this.inFlight.get(id);
    if (running && running.binding === checked.binding) return running.probe;
    const entry = {
      binding: checked.binding,
      probe: this.run(id, checked).then((probe) => {
        this.probes.set(id, { binding: checked.binding, probe });
        if (probe.reachable) this.heard.set(id, { binding: checked.binding, at: probe.at });
        return probe;
      }),
    };
    void entry.probe
      .finally(() => {
        if (this.inFlight.get(id) === entry) this.inFlight.delete(id);
      })
      .catch(() => undefined);
    this.inFlight.set(id, entry);
    return entry.probe;
  }

  private async run(id: string, checked: Checked): Promise<Probe> {
    const expiry = checked.record.expiresAt;
    try {
      const found = await this.ask(checked, () => this.stillBound(id, checked.binding));
      return { at: this.now(), reachable: true, ...found, ...(expiry ? { credentialExpiresAt: expiry } : {}) };
    } catch (error) {
      const problem =
        error instanceof Refused
          ? { reason: error.reason, message: error.message.slice(0, 500) }
          : { reason: "unreachable" as const, message: `Linked daemon ${id} could not be read.` };
      return {
        at: this.now(),
        reachable: false,
        tools: [],
        ...(expiry ? { credentialExpiresAt: expiry } : {}),
        problem,
      };
    }
  }

  /** Every check that needs nothing from the network: refused here, nothing is sent anywhere. */
  private async checkLocally(id: string, remote: RemoteDaemonSpec | undefined): Promise<Checked> {
    const enroll = `Run \`orrery remote enroll ${id} --coordinator\`, or enroll it for the coordinator in Settings.`;
    if (!remote)
      throw new Refused("not-configured", `coordinator.linkedDaemons names ${id}, which remotes[] no longer has.`);
    let profile;
    try {
      profile = remoteProfile(remote);
    } catch (error) {
      throw new Refused(
        "profile-invalid",
        error instanceof OrreryError ? error.message : `remotes[${id}] cannot be dialled as configured.`,
      );
    }
    const file = enrollmentFile(this.options.configDir, id, "coordinator");
    if (enrollmentInProgress(file))
      throw new Refused("not-enrolled", `Remote ${id} is being enrolled for the coordinator now; nothing was sent.`);
    let record: Enrollment | undefined;
    try {
      record = readEnrollment(file, "coordinator");
    } catch {
      throw new Refused(
        "enrollment-unreadable",
        `The coordinator enrollment of remote ${id} cannot be read. ${enroll}`,
      );
    }
    if (!record) throw new Refused("not-enrolled", `Remote ${id} is not enrolled for the coordinator. ${enroll}`);
    if (record.profile !== id)
      throw new Refused(
        "enrollment-unreadable",
        `The coordinator enrollment on file for ${id} is another remote's. ${enroll}`,
      );
    if (!sameRoute(routeOf(profile), record.route))
      throw new Refused(
        "route-changed",
        `Remote ${id} is configured to a different address, port, jump host or server than it was enrolled over. Nothing was sent. ${enroll}`,
      );
    let workspaceId: string;
    try {
      workspaceId = await this.options.workspaceId();
    } catch {
      throw new Refused("workspace-changed", `This workspace's id cannot be read, so nothing was sent to ${id}.`);
    }
    if (record.principalId !== `coordinator-${workspaceId}`)
      throw new Refused(
        "workspace-changed",
        `Remote ${id} was enrolled for another workspace's coordinator (${record.principalId}). Nothing was sent. ${enroll}`,
      );
    if (this.otherWorkspace.get(id) === `${record.credentialId}@${record.enrolledAt}`)
      throw new Refused(
        "workspace-changed",
        `The daemon on ${id} answered as a workspace other than the enrolled one, so it is not contacted again. ${enroll}`,
      );
    if (record.expiresAt !== undefined && Date.parse(record.expiresAt) <= this.now())
      throw new Refused(
        "credential-expired",
        `The coordinator credential for ${id} expired at ${record.expiresAt}. Nothing was sent. ${enroll}`,
      );
    const token = readIssuedToken(file, record);
    if (token === undefined || credentialIdOf(token) !== record.credentialId)
      throw new Refused(
        "credential-missing",
        `The coordinator credential enrolled for ${id} is not on file as enrolled. Nothing was sent. ${enroll}`,
      );
    return { remote, record, token, profile, binding: bindingOf(remote, record, workspaceId, token) };
  }

  /** Whether the local checks, run now, find the daemon still linked under this binding. */
  private async stillBound(id: string, binding: string): Promise<boolean> {
    const now = await this.current(id);
    return now !== UNLINKED && "binding" in now && now.binding === binding;
  }

  /**
   * On one pinned connection: `hello`, then discovery, each checked before anything more is asked.
   * Once the tunnel is open, and before each call (so before the credential is sent), `bound` must
   * find the binding the probe was made under still in force; if not, nothing is sent.
   */
  private async ask(
    { remote, record, token, profile }: Checked,
    bound: () => Promise<boolean>,
  ): Promise<Omit<Probe, "at" | "reachable">> {
    const id = remote.id;
    const superseded = () =>
      new Refused(
        "unreachable",
        `The link, configuration, enrollment or credential of ${id} changed while it was being reached; the credential was not sent.`,
      );
    const tunnel =
      this.options.tunnel?.(remote, record) ??
      new SshTunnel({
        profile,
        knownHostsFile: remoteFiles(this.options.configDir, remote).knownHostsFile,
        pinnedOnly: true,
        expectKeys: record.keys,
        ...tailnetDial(profile),
      });
    const client = new RemoteDaemonClient({
      connect: () => tunnel.connect(),
      token,
      timeoutMs: this.options.timeoutMs ?? 10_000,
    });
    try {
      try {
        await tunnel.open();
      } catch (error) {
        throw new Refused(
          "unreachable",
          `SSH to ${id} failed${error instanceof TunnelRefusal ? ` (${error.code})` : ""}; nothing was sent.`,
        );
      }
      if (!(await bound())) throw superseded();
      return await client.onOneConnection(async (send) => {
        const call: typeof send = async (method, params, options) => {
          if (!(await bound())) throw superseded();
          return send(method, params, options);
        };
        const hello = HelloResultSchema.safeParse(
          await call("hello", { client: "orrery-daemon/coordinator", ...helloOffer() }),
        );
        if (!hello.success)
          throw new Refused("protocol", `The daemon on ${id} did not answer hello as an Orrery daemon does.`);
        if (!daemonRelation(hello.data.protocol))
          throw new Refused(
            "protocol",
            `The daemon on ${id} speaks protocol ${formatProtocolVersion(hello.data.protocol)}, which this daemon cannot reach.`,
          );
        if (hello.data.identity?.workspaceId !== record.workspaceId) this.changedWorkspace(id, record);
        const raw = await call("operator.discover", {});
        const discovery = OperatorDiscoverySchema.safeParse(raw);
        if (!discovery.success)
          throw new Refused("protocol", `The daemon on ${id} did not answer discovery as an Orrery daemon does.`);
        if (discovery.data.target.workspaceId !== record.workspaceId) this.changedWorkspace(id, record);
        if (discovery.data.principalId !== record.principalId)
          throw new Refused(
            "authority-changed",
            `The daemon on ${id} reads the coordinator credential as another principal. Nothing more was asked.`,
          );
        const problem = checkCoordinatorAuthority(hello.data, discovery.data, record.principalId);
        if (problem)
          throw new Refused(
            "authority-changed",
            `The coordinator credential for ${id} is not exactly the coordinator preset there now: ${problem}. Nothing more was asked.`,
          );
        const version = discovery.data.orreryVersion;
        return {
          target: discovery.data.target,
          protocol: { major: hello.data.protocol.major, minor: hello.data.protocol.minor },
          ...(LINKED_DAEMON_VERSION.test(version) ? { orreryVersion: version } : {}),
          tools: linkedDaemonTools(hello.data, discovery.data),
        };
      });
    } catch (error) {
      if (error instanceof Refused) throw error;
      if (error instanceof RemoteFault)
        throw error.code.startsWith("AUTH_")
          ? new Refused(
              "refused",
              `The daemon on ${id} refused the coordinator credential (${codeOf(error)}). Enroll it again for the coordinator.`,
            )
          : error.code === "PROTOCOL_METHOD" || error.code === "NOT_SUPPORTED"
            ? new Refused(
                "protocol",
                `The daemon on ${id} does not answer what the coordinator reads (${codeOf(error)}).`,
              )
            : new Refused("unreachable", `The daemon on ${id} answered ${codeOf(error)}.`);
      if (error instanceof RemoteUnreachable)
        throw new Refused("unreachable", `The connection to ${id} was lost or timed out; nothing it said is used.`);
      throw error;
    } finally {
      client.close();
      await tunnel.close().catch(() => undefined);
    }
  }

  /** The daemon there is another workspace: refused now, and not dialled again under this enrollment. */
  private changedWorkspace(id: string, record: Enrollment): never {
    this.otherWorkspace.set(id, `${record.credentialId}@${record.enrolledAt}`);
    throw new Refused(
      "workspace-changed",
      `The daemon on ${id} did not name the workspace it was enrolled as. Nothing more was asked, and it is not contacted again until it is enrolled again for the coordinator.`,
    );
  }
}
