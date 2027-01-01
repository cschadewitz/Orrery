/**
 * The parts of the `dashboard.*` contract (packages/protocol/src/dashboard.ts) the page needs at
 * run time, restated as literals (#2009).
 *
 * Why not import them: `@orrery/protocol`'s barrel builds its zod schemas when it loads, and
 * pulling one value from it puts zod and every schema in the page, about 240 KiB, which the
 * embedded budget (`scripts/embed.js`) does not have. So the page imports the contract's *types*
 * only (erased at build), and each value here is typed against them, so a rename breaks the
 * build. `test/contract.test.ts` holds every one equal to the protocol's own value.
 */
import type {
  DashboardCollection,
  DashboardFile,
  DashboardInvalidationReason,
  DashboardMemberLink,
  DashboardMemberReason,
  DashboardMemberState,
  DashboardMethod,
  DashboardPacketKind,
  DashboardRelayState,
  DashboardSectionName,
  DashboardSectionState,
  DashboardUnavailableReason,
  ProjectionLimits,
  ProjectionRejectReason,
} from "@orrery/protocol";

export const SESSION_METHOD = "dashboard.session" satisfies DashboardMethod;
export const OVERVIEW_METHOD = "dashboard.overview" satisfies DashboardMethod;
export const RUNS_METHOD = "dashboard.runs" satisfies DashboardMethod;
export const RUN_METHOD = "dashboard.run" satisfies DashboardMethod;
export const ATTENTION_METHOD = "dashboard.attention" satisfies DashboardMethod;
export const AGENTS_METHOD = "dashboard.agents" satisfies DashboardMethod;
export const FLEET_METHOD = "dashboard.fleet" satisfies DashboardMethod;
export const FILES_METHOD = "dashboard.files" satisfies DashboardMethod;

/** Every packet kind the contract names (`DASHBOARD_PACKET_KINDS`). */
export const PACKET_KINDS = [
  "session",
  "overview",
  "runs",
  "run",
  "attention",
  "agents",
  "fleet",
  "files",
] as const satisfies readonly DashboardPacketKind[];
/**
 * The kinds this page reads: the answers to the eight methods a browser session may call
 * (#2006's allowlist, widened for the screens of #2009, the Fleet screen of #2013 and the files of
 * a run, #2547). The reader
 * refuses any other kind as unsupported, so a kind added to the contract is never read by rules
 * written for another.
 */
export const READ_KINDS = [
  "session",
  "overview",
  "runs",
  "run",
  "attention",
  "agents",
  "fleet",
  "files",
] as const satisfies readonly DashboardPacketKind[];
export type ReadKind = (typeof READ_KINDS)[number];

/** A hub's members (#2012): `DASHBOARD_FLEET_MAX_MEMBERS`, `DASHBOARD_MEMBER_STATES`, … */
export const FLEET_MAX_MEMBERS = 16;
export const MEMBER_STATES = [
  "current",
  "stale",
  "never",
  "refused",
  "identity-changed",
  "unsupported",
  "forbidden",
] as const satisfies readonly DashboardMemberState[];
export const MEMBER_REASONS = [
  "not-read-yet",
  "unreachable",
  "tunnel-refused",
  "timed-out",
  "busy",
  "late",
  "invalid-answer",
  "failed",
  "enrolling",
  "not-enrolled",
  "expired",
  "credential-refused",
  "scope-changed",
  "workspace-changed",
  "principal-changed",
  "no-dashboard",
  "protocol",
  "scope-restricted",
] as const satisfies readonly DashboardMemberReason[];
export const MEMBER_LINKS = ["ssh", "tailnet"] as const satisfies readonly DashboardMemberLink[];
/** How the member a relayed row read named answered it (`DASHBOARD_RELAY_STATES`, 2.97). */
export const RELAY_STATES = ["current", "unavailable", "forbidden"] as const satisfies readonly DashboardRelayState[];

export const SCHEMA_MAJOR = 1;
export const PROTOCOL_MAJOR = 2;

export const SECTIONS = [
  "runs",
  "attention",
  "sessions",
  "agents",
  "host",
] as const satisfies readonly DashboardSectionName[];
export const SECTION_STATES = [
  "ok",
  "forbidden",
  "unavailable",
  "not-measured",
] as const satisfies readonly DashboardSectionState[];
export const UNAVAILABLE_REASONS = [
  "no-source",
  "busy",
  "failed",
] as const satisfies readonly DashboardUnavailableReason[];

/** The grant each part needs (`DASHBOARD_SECTION_GRANTS`); `null`: any signed-in caller. */
export const SECTION_GRANTS: Readonly<Record<DashboardSectionName, string | null>> = {
  runs: "runs.read",
  attention: "runs.read",
  sessions: null,
  agents: "agents.read",
  host: "host.telemetry.read",
};

/** The grant each part of a row packet needs (`DASHBOARD_PART_GRANTS`); `null`: any signed-in caller. */
export const PART_GRANTS = {
  runs: { runs: "runs.read" },
  run: { run: "runs.read", attention: "runs.read" },
  attention: { attention: "runs.read" },
  agents: { agents: "agents.read", sessions: null, liveSessions: "runs.read" },
  files: { files: "artifacts.read" },
} as const;

/**
 * The files of a run (#2547): `DASHBOARD_FILES_PATH`, what goes after it (`DASHBOARD_FILE_TOKEN`),
 * how a file may be shown (`DASHBOARD_FILE_PREVIEWS`), which version of its bytes a row speaks of
 * (`DASHBOARD_FILE_REVISION`), and the longest name.
 */
export const FILES_PATH = "/dashboard/api/files/";
export const FILE_TOKEN = /^[A-Za-z0-9_-]{1,512}$/;
export const FILE_REVISION = /^[0-9a-f]{32}$/;
export const FILE_PREVIEWS = ["image", "audio", "video", "text"] as const satisfies readonly DashboardFile["preview"][];
export const FILE_NAME_LENGTH = 255;

/** The attention sources the page shows in full (`PROJECTION_ATTENTION_SOURCES`); any other is a generic row. */
export const ATTENTION_SOURCES = ["gate", "permission", "failure"] as const;

/** The event stream (#2007): `DASHBOARD_EVENTS_PATH`, its heartbeat, and the longest event read. */
export const EVENTS_PATH = "/dashboard/api/events";
export const EVENTS_HEARTBEAT_MS = 15_000;
export const EVENT_LENGTH = 4096;
/** `DASHBOARD_INVALIDATED`, and what its params can name (`DASHBOARD_COLLECTIONS`, …). */
export const INVALIDATED = "dashboard.invalidated";
export const COLLECTIONS = [
  "overview",
  "runs",
  "attention",
  "agents",
  "fleet",
  "session",
] as const satisfies readonly DashboardCollection[];
export const RUN_COLLECTIONS = ["runs", "attention"] as const satisfies readonly DashboardCollection[];
export const INVALIDATION_REASONS = [
  "changed",
  "grant-changed",
  "overflow",
] as const satisfies readonly DashboardInvalidationReason[];

/** The contract's own limits (`PROJECTION_LIMITS`): a session that states others is refused. */
export const LIMITS: ProjectionLimits = { pageSize: 50, maxPageSize: 100, textBytes: 16_384, packetBytes: 262_144 };
/** `PROJECTION_ID_LENGTH`, `PROJECTION_SUMMARY_LENGTH`, `PROJECTION_CURSOR_LENGTH`, `PROJECTION_NAME_LENGTH`. */
export const ID_LENGTH = 512;
export const SUMMARY_LENGTH = 500;
export const CURSOR_LENGTH = 2048;
export const NAME_LENGTH = 80;

export type RejectReason = ProjectionRejectReason;

/**
 * Approve-in-app sign-in (#2018, protocol 2.99): the browser's two routes, the code's alphabet
 * and length, and how often the page asks while it waits when the daemon does not say.
 */
export const SIGNIN_PATH = "/dashboard/api/signin";
export const SIGNIN_WAIT_PATH = "/dashboard/api/signin/wait";
export const SIGNIN_CODE_ALPHABET = "23456789ABCDEFGHJKMNPQRSTUVWXYZ";
export const SIGNIN_CODE_LENGTH = 8;
export const SIGNIN_POLL_MS = 2_000;
