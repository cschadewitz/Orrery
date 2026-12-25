// What a released 0.7.x makes of the permission sidecars this build writes (#702). The answers are the
// verbatim 0.7 reader's, kept in packages/daemon/test/fixtures; a case's input is the file's text.
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";
import {
  decidePermission,
  readPermissionPolicyFile,
  recordAlwaysDecision,
  replacePermissionPolicyFile,
} from "@orrery/agents";
import { AgentSpecSchema } from "@orrery/core";
import {
  releasedLoadEffectivePermissionPolicy,
  releasedReadPermissionPolicyFile,
  releasedRefuseUnsupportedPolicyReplacement,
} from "../../../packages/daemon/test/fixtures/released-0.7-permission-reader.js";

// The default policy (no `default:`), so an in-workspace edit is allowed by the floor.
const agent = AgentSpecSchema.parse({ id: "claude", command: "claude-code-acp" });
const T0 = Date.parse("2026-11-23T10:00:00.000Z");
const HOUR = 60 * 60 * 1000;

const request = (dir, kind, path) => ({
  sessionId: "s",
  toolCall: { toolCallId: "t", title: `${kind} ${path}`, kind, locations: [{ path: join(dir, path) }] },
  options: [{ optionId: "once", name: "Allow once", kind: "allow_once" }],
});

/** Runs `work` with a workspace of its own and its sidecar. */
async function workspace(work) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-lifetime-"));
  try {
    return await work(dir, join(dir, "orrery.permissions.json"));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** What `work` answers, or the code it refuses with. */
const answered = (work) => work.catch((error) => ({ refused: error.code ?? String(error) }));

const always = (dir, file, decision, kind, path, lifetime) =>
  recordAlwaysDecision({
    file,
    agentId: agent.id,
    request: request(dir, kind, path),
    decision,
    workspaceCwd: dir,
    ...(lifetime ? { expiresAt: new Date(T0 + lifetime).toISOString() } : {}),
    now: () => new Date(T0),
  });

export default {
  released: {
    run: (text) =>
      workspace(async (dir, file) => {
        writeFileSync(file, text);
        // As its session loads the policy: a file it cannot read is skipped, and reported.
        const skipped = [];
        const policy = await releasedLoadEffectivePermissionPolicy(agent, [file], (f) => skipped.push(f));
        const decide = (kind, path) => decidePermission(policy, request(dir, kind, path), { workspaceCwd: dir });
        return {
          read: await answered(releasedReadPermissionPolicyFile(file)),
          skipped: skipped.map((f) => relative(dir, f)),
          fetchBuildOut: decide("fetch", "build.out"),
          editOther: decide("edit", "other.ts"),
          replace: (await answered(releasedRefuseUnsupportedPolicyReplacement(file))) ?? "allowed",
          unchanged: readFileSync(file, "utf8") === text,
        };
      }),
    async *cases() {
      yield {
        name: "a permanent deny and a timed allow",
        input: await workspace(async (dir, file) => {
          await always(dir, file, "deny", "edit", "secret.ts");
          await always(dir, file, "allow", "fetch", "build.out", HOUR);
          return readFileSync(file, "utf8");
        }),
      };
      yield {
        name: "the last lifetime taken out again",
        input: await workspace(async (dir, file) => {
          await always(dir, file, "allow", "fetch", "build.out", HOUR);
          const rules = (await readPermissionPolicyFile(file)).agents[agent.id].rules;
          const kept = rules.map(({ expiresAt: _drop, ...rule }) => rule);
          await replacePermissionPolicyFile(file, { version: 3, agents: { [agent.id]: { rules: kept } } });
          return readFileSync(file, "utf8");
        }),
      };
      // Not a file this build writes: the one shape 0.7.x would read as permanent.
      const match = { kind: "execute", titlePattern: "^make$" };
      const timed = { match, decision: "allow", expiresAt: "2000-01-01T00:00:00.000Z" };
      yield {
        name: "version 1 with a lifetime",
        input: JSON.stringify({ version: 1, agents: { claude: { rules: [timed] } } }),
      };
    },
  },
};
