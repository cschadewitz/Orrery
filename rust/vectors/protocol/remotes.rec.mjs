// What `remotes.enroll` takes, and what a daemon says of itself in `list_daemons`.
import { linkedDaemonsOf } from "../../../packages/protocol/src/linked-daemons.ts";
import { RemotesEnrollParamsSchema } from "../../../packages/protocol/src/remotes.ts";

const binding = `sha256:${"0".repeat(64)}`;
const expiresAt = "2027-03-01T00:00:00.000Z";
const purposes = [undefined, "delegation", "dashboard", "coordinator", "another"];

export default {
  enroll: {
    run: (params) => {
      const parsed = RemotesEnrollParamsSchema.safeParse(params);
      return parsed.success ? { data: parsed.data } : { issues: parsed.error.issues };
    },
    cases: [
      { id: "build-1" },
      { id: "build-1", hostKeys: ["SHA256:abc"], jumpHostKeys: [], expect: binding },
      { id: "build-1", another: 1 },
      { id: "Build 1" },
      {},
      ...purposes.flatMap((purpose) =>
        [
          {},
          { credential: "text" },
          { rotate: true },
          { rotate: false },
          { credential: "text", rotate: true },
          { credential: "text", rotate: false },
          { expiresAt },
          { expiresAt: "soon" },
          { credential: "text", rotate: true, expiresAt },
        ].map((params) => ({ id: "build-1", ...(purpose ? { purpose } : {}), ...params })),
      ),
    ].map((input) => ({ input })),
  },
  "linked-daemons": {
    run: (discovery) => linkedDaemonsOf(discovery),
    cases: [
      {
        input: {
          target: {
            workspaceId: "00000000-0000-4000-8000-000000000001",
            instanceId: "00000000-0000-4000-8000-000000000002",
          },
          protocol: { major: 2, minor: 170 },
          orreryVersion: "0.10.0",
          principalId: "owner",
          authentication: "credential",
          scope: { runs: "all", workflows: "*", permissions: [] },
          operations: [],
          collections: [],
          asOf: "2026-12-25T00:00:00.000Z",
        },
      },
    ],
  },
};
