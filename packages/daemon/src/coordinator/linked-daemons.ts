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
 *
 * Owned links (#1899, ADR 0014). A link belongs to the principal on this daemon who enrolled it, as
 * the coordinator enrollment record names them (`enrolledBy`, recorded from the enrolling call's
 * authenticated principal). Every list row, probe and session is asked for one principal (the
 * coordinator thread's owner, or the caller of `coordinator.daemons.list`), and the local checks
 * refuse, before anything is sent, a link that principal did not enroll: one another person enrolled
 * (`not-enrolled`), or one whose record names nobody, as every record written before #1899 does
 * (`enrollment-unreadable`: its owner is unverified, so it is never guessed; enrolling it again names
 * one). The owner is part of the binding, so it is checked again before every call a probe or a session
 * sends, and a link enrolled again by someone else mid-call sends nothing more.
 *
 * Routed calls (#1899). `session` is how the coordinator's gateway makes a call on a linked daemon,
 * and it never answers from a probe: every session runs the local checks now, opens its own pinned
 * connection, and asks `hello` and discovery on it with every check above (the same `ask`), before
 * the gateway may make any call on that connection. The binding is checked again before each of the
 * gateway's calls, as before the probe's own, so a call is never sent under a link, route, enrollment,
 * credential or workspace other than the one the session was opened under. Whether a call was sent
 * is tracked: a session that fails after a call was sent says so (`LinkedSessionFailure.sent`), so a
 * change can be recorded `unknown` rather than guessed. Every call is made with the coordinator
 * credential, and the daemon there authorizes it with its own guard, as any call.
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
  type HelloResult,
  LINKED_DAEMON_VERSION,
  OPERATOR_TOOLS,
  OperatorDiscoverySchema,
  type CoordinatorDaemonView,
  type LinkedDaemonProblem,
  type OperatorDiscovery,
  type CoordinatorRelayStartRequest,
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

/**
 * A verified connection to one linked daemon (#1899): what `hello` and discovery said on it, after
 * every check, and `call` for the gateway's calls on that same connection. Only valid inside the
 * `session` callback.
 */
export interface LinkedDaemonSession {
  id: string;
  /** This daemon's name for it: `remotes[].name`, or its id. */
  name: string;
  /** The store it serves, from its discovery on this connection. */
  target: OperatorDiscovery["target"];
  /** Its methods, from `hello` on this connection. */
  methods: readonly string[];
  /** What the coordinator credential may do there, from discovery on this connection. */
  discovery: OperatorDiscovery;
  /** The coordinator's read tools it offers now (`linkedDaemonTools`). */
  tools: readonly string[];
  /**
   * One call on this connection with the coordinator credential. The binding is checked again first;
   * when it changed nothing is sent and this throws `LinkedSessionFailure` with `sent: false`. Throws
   * `RemoteFault` when the daemon answered with a refusal and `RemoteUnreachable` when it did not
   * answer (the call may have been made).
   *
   * `beforeSend`, when given, is asked after every other check, synchronously, with nothing awaited
   * between it and the send: the caller's own authority as it stands just before the call goes out.
   * When it throws, nothing is sent and the call throws what it threw.
   */
  call(method: string, params: unknown, beforeSend?: () => void): Promise<unknown>;
  /**
   * An app relay's only (#1903): ask the person, in the app, to start a workflow on that computer
   * (`COORDINATOR_RELAY_START`). Answers the app's `CoordinatorRelayStartAnswer` unparsed; throws as
   * `call` does. A dialled link has none: its credential is read-only and nothing asks a person there.
   */
  start?(request: {
    thread: string;
    action: string;
    target: CoordinatorRelayStartRequest["target"];
    /** The approved `start_workflow` command; checked against the request's schema before it is sent. */
    command: unknown;
  }): Promise<unknown>;
}

/**
 * A routed call (#1899) that did not get an answer it could use: refused before anything was sent
 * (`sent: false`), or lost after a call was sent on the session (`sent: true`: the remote may have
 * acted on it). The message is this daemon's own words. `lastHeardAt` is when the daemon last answered
 * every check under the binding in force, when it ever has.
 */
export class LinkedSessionFailure extends Error {
  override readonly name = "LinkedSessionFailure";
  constructor(
    readonly reason: LinkedDaemonProblem,
    message: string,
    readonly sent: boolean,
    readonly lastHeardAt?: string,
  ) {
    super(message);
  }
}

/** What the session callback threw, carried through `ask` untouched. */
class InSession extends Error {
  constructor(readonly inner: unknown) {
    super("in session");
  }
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
export class Refused extends Error {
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
 * `hello`, then discovery, on one connection (`call`), each checked before anything more is asked: a
 * protocol this daemon reaches, the expected workspace (else `otherWorkspace`, which throws), the
 * expected principal, and exactly the `coordinator` preset's reads (`checkCoordinatorAuthority`).
 * Throws `Refused` in this daemon's words. Shared by dialled links and the app relay (#1903).
 */
export async function coordinatorHandshake(
  id: string,
  call: (method: string, params: unknown) => Promise<unknown>,
  expected: { workspaceId: string; principalId: string },
  otherWorkspace: () => never,
): Promise<{ hello: HelloResult; discovery: OperatorDiscovery }> {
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
  if (hello.data.identity?.workspaceId !== expected.workspaceId) otherWorkspace();
  const raw = await call("operator.discover", {});
  const discovery = OperatorDiscoverySchema.safeParse(raw);
  if (!discovery.success)
    throw new Refused("protocol", `The daemon on ${id} did not answer discovery as an Orrery daemon does.`);
  if (discovery.data.target.workspaceId !== expected.workspaceId) otherWorkspace();
  if (discovery.data.principalId !== expected.principalId)
    throw new Refused(
      "authority-changed",
      `The daemon on ${id} reads the coordinator credential as another principal. Nothing more was asked.`,
    );
  const problem = checkCoordinatorAuthority(hello.data, discovery.data, expected.principalId);
  if (problem)
    throw new Refused(
      "authority-changed",
      `The coordinator credential for ${id} is not exactly the coordinator preset there now: ${problem}. Nothing more was asked.`,
    );
  return { hello: hello.data, discovery: discovery.data };
}

/** What a failed exchange with a linked daemon means, in this daemon's words: a `Refused`, or `error` itself. */
export function linkFailure(id: string, error: unknown): unknown {
  if (error instanceof Refused) return error;
  if (error instanceof RemoteFault)
    return error.code.startsWith("AUTH_")
      ? new Refused(
          "refused",
          `The daemon on ${id} refused the coordinator credential (${codeOf(error)}). Enroll it again for the coordinator.`,
        )
      : error.code === "PROTOCOL_METHOD" || error.code === "NOT_SUPPORTED"
        ? new Refused("protocol", `The daemon on ${id} does not answer what the coordinator reads (${codeOf(error)}).`)
        : new Refused("unreachable", `The daemon on ${id} answered ${codeOf(error)}.`);
  if (error instanceof RemoteUnreachable)
    return new Refused("unreachable", `The connection to ${id} was lost or timed out; nothing it said is used.`);
  return error;
}

/**
 * Registry reads a linked daemon never offers the coordinator: the keyed-command lookup (#474,
 * held feature/mobile-companion), and the agent-designed view reads (#1974). Command receipts reach a linked coordinator only once that
 * access is reviewed for linked daemons; the operator and mobile receipt paths are unchanged.
 */
const LINKED_UNOFFERED_TOOLS: ReadonlySet<string> = new Set([
  "get_command_status",
  // Agent-designed views (#1974): views on a linked daemon are not built, so none of their reads
  // is offered there, whatever that daemon's credential may read.
  "get_ui_catalog",
  "validate_ui_view",
  "list_ui_views",
  "get_ui_view",
  "get_ui_feedback",
]);

/**
 * The coordinator's read tools a linked daemon offers: those whose method its `hello.methods` lists
 * and this credential's discovery permits, whose collection it serves, and whose grants are within
 * the coordinator's reads as this release defines them. Never `list_daemons`: a linked daemon cannot
 * lead the coordinator to a third one, and never a tool in `LINKED_UNOFFERED_TOOLS`.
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
      !LINKED_UNOFFERED_TOOLS.has(tool.name) &&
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
  /** The principal the checks were made for: the link's verified owner. */
  owner: string;
  remote: RemoteDaemonSpec;
  record: Enrollment;
  token: string;
  profile: ReturnType<typeof remoteProfile>;
  binding: string;
}

/** What `hello` and discovery proved on a routed call's connection. */
interface Verified {
  discovery: OperatorDiscovery;
  methods: string[];
  tools: string[];
}

/**
 * A routed call's own call on the verified connection; `onSend` is told just before it is sent, with
 * nothing awaited between, and nothing is sent when it throws.
 */
type SessionCall = (method: string, params: unknown, onSend: () => void) => Promise<unknown>;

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
   * Every configured linked daemon, as `owner` may use it: probed now (or within `freshMs`), in
   * configuration order. A link `owner` did not enroll (or whose owner is unverified) is refused
   * locally and never probed for them. An id no longer in `coordinator.linkedDaemons` when its row is
   * decided has no row.
   */
  async list(owner: string): Promise<CoordinatorDaemonView[]> {
    const ids = [...new Set(this.options.config().linked)];
    const rows = await Promise.all(ids.map((id) => this.row(id, owner)));
    return rows.filter((row): row is CoordinatorDaemonView => row !== undefined);
  }

  /** The ids `coordinator.linkedDaemons` names now, each once, in configuration order. */
  ids(): string[] {
    return [...new Set(this.options.config().linked)];
  }

  /**
   * Who may use the link to `id` (#1899), as its coordinator enrollment record says now: the principal
   * who enrolled it, or `undefined` when no record names one (none on file, unreadable, or written
   * before link owners were recorded). Synchronous and read-only; it sends nothing. `session` and
   * `list` check the same again, with every other local check, before anything is sent.
   */
  enrolledBy(id: string): string | undefined {
    try {
      const record = readEnrollment(enrollmentFile(this.options.configDir, id, "coordinator"), "coordinator");
      return record?.profile === id ? record.enrolledBy : undefined;
    } catch {
      return undefined;
    }
  }

  /**
   * A routed call's connection (#1899): the local checks now, then a pinned connection of its own on
   * which `hello` and discovery pass every check, then `use` with that connection. Never a probe's
   * answer, fresh or running: what the gateway acts on was checked on the connection it uses. Throws
   * `LinkedSessionFailure` when the daemon is not linked, is refused or cannot be reached, or when the
   * connection is lost (`sent` says whether one of `use`'s calls had been sent); rethrows what `use`
   * threw otherwise (a `RemoteFault` its call got, say).
   */
  async session<T>(id: string, owner: string, use: (session: LinkedDaemonSession) => Promise<T>): Promise<T> {
    const checked = await this.current(id, owner);
    if (checked === UNLINKED)
      throw new LinkedSessionFailure("not-configured", `coordinator.linkedDaemons does not name ${id}.`, false);
    if (!("binding" in checked)) {
      const problem = checked.problem!;
      throw new LinkedSessionFailure(problem.reason, problem.message, false);
    }
    const heard = () => {
      const last = this.heard.get(id);
      return last && last.binding === checked.binding ? new Date(last.at).toISOString() : undefined;
    };
    let sent = false;
    try {
      return await this.ask(
        checked,
        () => this.stillBound(id, checked),
        async (found, call) => {
          // Every check passed on this connection: heard now, under this binding.
          this.heard.set(id, { binding: checked.binding, at: this.now() });
          return use({
            id,
            name: (checked.remote.name ?? id).slice(0, 200),
            target: found.discovery.target,
            methods: found.methods,
            discovery: found.discovery,
            tools: found.tools,
            call: async (method, params, beforeSend) => {
              // `call` checks the binding before it sends; past it, the call is on the wire.
              return call(method, params, () => {
                beforeSend?.();
                sent = true;
              });
            },
          });
        },
      );
    } catch (error) {
      if (error instanceof LinkedSessionFailure) throw error;
      if (error instanceof Refused)
        throw new LinkedSessionFailure(error.reason, error.message.slice(0, 500), sent, heard());
      if (error instanceof RemoteUnreachable && !sent)
        throw new LinkedSessionFailure(
          "unreachable",
          `The connection to ${id} was lost or timed out before the call was sent; nothing was sent.`,
          false,
          heard(),
        );
      throw error;
    }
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
  private async current(id: string, owner: string): Promise<Checked | Probe | typeof UNLINKED> {
    if (!this.isLinked(id)) return UNLINKED;
    const remote = this.remoteOf(id);
    try {
      return await this.checkLocally(id, remote, owner);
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
  private async row(id: string, owner: string): Promise<CoordinatorDaemonView | undefined> {
    for (let attempt = 0; ; attempt++) {
      const checked = await this.current(id, owner);
      if (checked === UNLINKED) return undefined;
      if (!("binding" in checked)) return this.view(id, this.remoteOf(id), checked);
      const { binding } = checked;
      const last = this.probes.get(id);
      if (last && last.binding === binding && this.fresh(last.probe, checked.record))
        return this.view(id, checked.remote, last.probe, binding);
      const probe = await this.probe(id, checked);
      const after = await this.current(id, owner);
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
      const found = await this.ask(checked, () => this.stillBound(id, checked));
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
  private async checkLocally(id: string, remote: RemoteDaemonSpec | undefined, owner: string): Promise<Checked> {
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
    // The remote's one enrollment lock stands beside its delegation record, whatever the purpose.
    if (enrollmentInProgress(enrollmentFile(this.options.configDir, id)))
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
    // The link's owner (#1899, ADR 0014): only threads of the person who enrolled it may use it. A
    // record that names nobody has no verified owner and is used by no one; it is never guessed.
    if (record.enrolledBy === undefined)
      throw new Refused(
        "enrollment-unreadable",
        `The coordinator enrollment of remote ${id} does not record who enrolled it, so no coordinator thread may use it. Nothing was sent. ${enroll}`,
      );
    if (record.enrolledBy !== owner)
      throw new Refused(
        "not-enrolled",
        `Remote ${id} was enrolled for the coordinator by another person; only that person's coordinator threads may use it. Nothing was sent.`,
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
    return { owner, remote, record, token, profile, binding: bindingOf(remote, record, workspaceId, token) };
  }

  /**
   * Whether the local checks, run now for the same principal, find the daemon still linked under this
   * binding (which holds the record, so the link's owner).
   */
  private async stillBound(id: string, checked: Checked): Promise<boolean> {
    const now = await this.current(id, checked.owner);
    return now !== UNLINKED && "binding" in now && now.binding === checked.binding;
  }

  /**
   * On one pinned connection: `hello`, then discovery, each checked before anything more is asked.
   * Once the tunnel is open, and before each call (so before the credential is sent), `bound` must
   * find the binding the probe was made under still in force; if not, nothing is sent.
   */
  private async ask(checked: Checked, bound: () => Promise<boolean>): Promise<Omit<Probe, "at" | "reachable">>;
  private async ask<T>(
    checked: Checked,
    bound: () => Promise<boolean>,
    use: (found: Verified, call: SessionCall) => Promise<T>,
  ): Promise<T>;
  private async ask<T>(
    { remote, record, token, profile }: Checked,
    bound: () => Promise<boolean>,
    use?: (found: Verified, call: SessionCall) => Promise<T>,
  ): Promise<Omit<Probe, "at" | "reachable"> | T> {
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
        const { hello, discovery } = await coordinatorHandshake(id, call, record, () =>
          this.changedWorkspace(id, record),
        );
        const version = discovery.orreryVersion;
        const tools = linkedDaemonTools(hello, discovery);
        if (use) {
          // A routed call's own calls, on this verified connection: the binding is asked again before
          // each one, and `onSend` is told just before a call is on the wire.
          const sessionCall: SessionCall = async (method, params, onSend) => {
            if (!(await bound())) throw superseded();
            onSend();
            return send(method, params);
          };
          try {
            return await use({ discovery, methods: [...(hello.methods ?? [])], tools }, sessionCall);
          } catch (error) {
            throw error instanceof Refused ? error : new InSession(error);
          }
        }
        return {
          target: discovery.target,
          protocol: { major: hello.protocol.major, minor: hello.protocol.minor },
          ...(LINKED_DAEMON_VERSION.test(version) ? { orreryVersion: version } : {}),
          tools,
        };
      });
    } catch (error) {
      if (error instanceof InSession) throw error.inner;
      throw linkFailure(id, error);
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
