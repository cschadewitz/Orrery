// What each enrollment purpose asks of a credential, and the names it gives.
import { OPERATIONS } from "../../../packages/daemon/src/auth/operations.ts";
import { PRESETS } from "../../../packages/daemon/src/auth/principal.ts";
import {
  assertPurposeEnabled,
  DELEGATION_METHODS,
  delegationKey,
  issuingPrincipal,
  PURPOSES,
} from "../../../packages/daemon/src/index.ts";
import { purposeRecordName, purposeTokenFileName } from "../../../packages/daemon/src/delegation/purposes.ts";
import { PROTOCOL_VERSION } from "../../../packages/protocol/src/index.ts";

const workspaceId = "00000000-0000-4000-8000-000000000001";
const purposes = Object.keys(PURPOSES);

const hello = (over = {}) => ({
  protocol: PROTOCOL_VERSION,
  orreryVersion: "0.10.0",
  capabilities: [],
  methods: [...DELEGATION_METHODS],
  ...over,
});
/** Every method these permissions reach, as `operator.discover` lists them. */
const reached = (permissions) =>
  Object.entries(OPERATIONS)
    .filter(
      ([, spec]) =>
        spec.mobile === undefined &&
        [spec.permission, ...(spec.additionalPermissions ?? [])].every((p) => p === null || permissions.includes(p)),
    )
    .map(([method]) => method);
const discovery = ({ permissions = [], operations = reached(permissions), scope = {}, ...over } = {}) => ({
  target: { workspaceId, instanceId: "00000000-0000-4000-8000-000000000002" },
  protocol: PROTOCOL_VERSION,
  orreryVersion: "0.10.0",
  principalId: "me",
  authentication: "credential",
  scope: { runs: "all", workflows: "*", permissions, ...scope },
  operations: operations.slice(0, 100),
  allOperations: operations,
  collections: [],
  asOf: "2026-12-25T00:00:00.000Z",
  ...over,
});
const exact = { principal: "me" };
const old = { protocol: { major: 1, minor: 0 } };
const delegated = { permissions: PRESETS.client.permissions, scope: { runs: "owned", workflows: ["b", "a"] } };
const dashboard = { permissions: PRESETS.dashboard.permissions };
const coordinator = { permissions: PRESETS.coordinator.permissions };

/** Those before the first name are for every purpose. */
const proofs = [
  { hello: hello(old), discovery: discovery(), workflows: [], exact },
  { hello: hello(), discovery: discovery(), workflows: [] },
  "delegation",
  { hello: hello({ methods: undefined }), discovery: discovery(delegated), workflows: ["a"] },
  { hello: hello({ methods: ["hello", "runs.get"] }), discovery: discovery(delegated), workflows: ["a"] },
  { hello: hello(), discovery: discovery({ ...delegated, operations: ["runs.list"] }), workflows: ["a"] },
  { hello: hello(), discovery: discovery(delegated), workflows: ["a"] },
  { hello: hello(), discovery: discovery(delegated), workflows: ["a", "c", "d"] },
  { hello: hello(), discovery: discovery({ ...delegated, scope: { workflows: "*" } }), workflows: ["a", "c"] },
  { hello: hello(), discovery: discovery(delegated), workflows: ["a", "b"], exact },
  { hello: hello(), discovery: discovery(delegated), workflows: ["b"], exact },
  { hello: hello(), discovery: discovery(delegated), workflows: ["a", "b"], exact: { principal: "other" } },
  { hello: hello(), discovery: discovery({ ...delegated, scope: { workflows: "*" } }), workflows: ["a"], exact },
  {
    hello: hello(),
    discovery: discovery({ ...delegated, scope: { runs: "owned", workflows: "*" } }),
    workflows: ["a"],
    exact,
  },
  {
    hello: hello(),
    discovery: discovery({ ...delegated, scope: { runs: "owned", workflows: [] } }),
    workflows: ["a"],
    exact,
  },
  "dashboard",
  { hello: hello(), discovery: discovery(dashboard), workflows: [], exact },
  { hello: hello(), discovery: discovery({ permissions: PRESETS.viewer.permissions }), workflows: [], exact },
  { hello: hello(), discovery: discovery({ permissions: PRESETS.owner.permissions }), workflows: [], exact },
  { hello: hello(), discovery: discovery({ ...dashboard, principalId: "other" }), workflows: [], exact },
  {
    hello: hello(),
    discovery: discovery({ ...dashboard, operations: ["runs.list", "a.new.method", "runs.cancel"] }),
    workflows: [],
    exact,
  },
  {
    hello: hello(),
    discovery: discovery({ ...dashboard, operations: reached(PRESETS.operator.permissions) }),
    workflows: [],
    exact,
  },
  {
    hello: hello(),
    discovery: discovery({ ...dashboard, operations: ["runs.cancel"], allOperations: undefined }),
    workflows: [],
    exact,
  },
  "coordinator",
  { hello: hello(), discovery: discovery(coordinator), workflows: [], exact },
  { hello: hello(), discovery: discovery({ ...coordinator, scope: { runs: "owned" } }), workflows: [], exact },
  { hello: hello(), discovery: discovery({ ...coordinator, scope: { workflows: ["a"] } }), workflows: [], exact },
  {
    hello: hello(),
    discovery: discovery({ permissions: [...coordinator.permissions, "runs.start", "plan.write", "config.read"] }),
    workflows: [],
    exact,
  },
  {
    hello: hello(),
    discovery: discovery({ permissions: [...coordinator.permissions, "runs.read"].reverse() }),
    workflows: [],
    exact,
  },
  { hello: hello(), discovery: discovery({ permissions: ["runs.read"] }), workflows: [], exact },
  { hello: hello(), discovery: discovery({ ...coordinator, operations: [] }), workflows: [], exact },
  {
    hello: hello(),
    discovery: discovery({ ...coordinator, operations: ["runs.list", "runs.start", "a.new.method"] }),
    workflows: [],
    exact,
  },
];

const reads = [...PRESETS.dashboard.permissions];
const grants = [
  { extraGrants: [] },
  { permissions: reads, extraGrants: [] },
  { permissions: reads, extraGrants: [], expiresAt: "someday" },
  { permissions: reads, extraGrants: [], expiresAt: "2027-03-01T00:00:00.000Z" },
  { permissions: [...reads, "runs.start", "a.new.grant"], extraGrants: ["secrets"], expiresAt: "2027-03-01" },
  { permissions: reads, extraGrants: ["secrets", "capabilities"], expiresAt: "2027-03-01" },
];
const machines = [
  "hub-box.example",
  "hub",
  "",
  "...",
  "--a--",
  `${"h".repeat(80)}.lan`,
  `${"h".repeat(16)}-${"h".repeat(80)}`,
  "Büro PC (2)",
  "机器",
  "-".repeat(200),
];

export default {
  authority: {
    run: ({ purpose, ...proof }) => PURPOSES[purpose].authority(proof) ?? null,
    cases: purposes.flatMap((purpose) => {
      let of = purpose;
      return proofs.flatMap((proof) => {
        if (typeof proof === "string") of = proof;
        return typeof proof === "string" || of !== purpose ? [] : [{ input: { purpose, ...proof } }];
      });
    }),
  },
  issued: {
    run: ({ purpose, ...credential }) => PURPOSES[purpose].issued?.(credential) ?? null,
    cases: purposes.flatMap((purpose) => grants.map((credential) => ({ input: { purpose, ...credential } }))),
  },
  spec: {
    run: (purpose) => {
      const { authority: _a, issued: _i, ...spec } = PURPOSES[purpose];
      return {
        ...spec,
        record: purposeRecordName("build-1", purpose),
        token: purposeTokenFileName("build-1", "AAAAAAAAAAAA", purpose),
      };
    },
    cases: purposes.map((input) => ({ input })),
  },
  principal: {
    run: ({ purpose, ...from }) => issuingPrincipal(purpose, from),
    cases: [
      ...purposes.flatMap((purpose) =>
        machines.map((machineName) => ({ input: { purpose, workspaceId, machineName } })),
      ),
      { input: { purpose: "dashboard", workspaceId: "w".repeat(60), machineName: "hub" } },
    ],
  },
  flags: {
    run: ({ purpose, on }) => {
      try {
        assertPurposeEnabled(purpose, (flag) => on.includes(flag));
        return null;
      } catch (error) {
        return { code: error.code, message: error.message, details: error.details };
      }
    },
    cases: purposes.flatMap((purpose) =>
      [[], ["coordinator"], ["coordinator-remote"], ["coordinator", "coordinator-remote"], ["daemon-dashboard"]].map(
        (on) => ({ input: { purpose, on } }),
      ),
    ),
  },
  key: {
    run: ({ parentRunId, delegationId, generation }) => delegationKey(parentRunId, delegationId, generation),
    cases: [
      { input: { parentRunId: "r", delegationId: "d", generation: 0 } },
      { input: { parentRunId: "r", delegationId: "d", generation: 1 } },
      { input: { parentRunId: "r", delegationId: "e", generation: 0 } },
    ],
  },
};
