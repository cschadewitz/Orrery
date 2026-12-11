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
  DashboardMethod,
  DashboardPacketKind,
  DashboardSectionName,
  DashboardSectionState,
  DashboardUnavailableReason,
  ProjectionLimits,
  ProjectionRejectReason,
} from "@orrery/protocol";

export const SESSION_METHOD = "dashboard.session" satisfies DashboardMethod;
export const OVERVIEW_METHOD = "dashboard.overview" satisfies DashboardMethod;

/** Every packet kind the contract names (`DASHBOARD_PACKET_KINDS`). */
export const PACKET_KINDS = [
  "session",
  "overview",
  "runs",
  "run",
  "attention",
  "agents",
  "fleet",
] as const satisfies readonly DashboardPacketKind[];
/**
 * The kinds this page reads: the answers to `dashboard.session` and `dashboard.overview`. The
 * reader refuses every other kind as unsupported, so a method the page does not consume yet is
 * never read by rules written for another.
 */
export const READ_KINDS = ["session", "overview"] as const satisfies readonly DashboardPacketKind[];
export type ReadKind = (typeof READ_KINDS)[number];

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

/** The contract's own limits (`PROJECTION_LIMITS`): a session that states others is refused. */
export const LIMITS: ProjectionLimits = { pageSize: 50, maxPageSize: 100, textBytes: 16_384, packetBytes: 262_144 };
/** `PROJECTION_ID_LENGTH`. */
export const ID_LENGTH = 512;

export type RejectReason = ProjectionRejectReason;
