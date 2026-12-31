/**
 * Which scenarios one machine plays (`--share 2/4`), and which of those one of two comparisons beside each other
 * on it (`--lane 1/2`). tools/test/rust-scenario-parts.test.js checks that no scenario is lost or played twice.
 */
import { shareOf } from "../share.mjs";

/** The slow ones, by GitHub's Linux machines: `--share` deals them out evenly. The others take about half a minute. */
export const MINUTES = {
  authority: 8,
  "asks-ended": 7.5,
  "claude-made-up": 7,
  "judge-claude": 6.5,
  "phone-alerts": 6.5,
  "ssh-hosts": 6.5,
  claude: 5,
  delegations: 5,
  "delegations-taken": 5,
  "claude-stood-still": 4.5,
  "judge-agent-claude": 4.5,
  "judge-setup": 4.5,
  "damaged-store": 3.5,
  "wire-fleet": 3.5,
  "agent-commands": 3,
  "delegations-bridged": 3,
  "hook-answers": 3,
  "hook-tools": 3,
  "runs-cut-off": 3,
  "tailnet-ingress": 3,
  "acp-random": 2.5,
  "coordinator-commands": 2.5,
  "delegations-pooled": 2.5,
  "hooks-random": 2.5,
  "judge-agent": 2.5,
  permissions: 2.5,
  "wire-coordinator-link-issued": 2.5,
  "coordinator-crashes": 2,
  files: 2,
  "hook-commands": 2,
  "phones-handover": 2,
  "wire-coordinator-link-records": 2,
  "wire-coordinator-link-watches": 2,
  "wire-coordinator-linked-ends": 2,
  "wire-evals": 2,
  "wire-remotes": 2,
  "workflow-steps": 2,
  "dashboard-commands": 1.5,
  "dashboard-lan": 1.5,
  "plugin-hosts": 1.5,
  "evals-cuts": 2,
  "evals-random": 1.5,
  "evals-worktrees": 1.5,
  grants: 1.5,
  "hook-programs": 1.5,
  "hooks-handover": 1.5,
  judge: 1.5,
  program: 1.5,
  startup: 1.5,
  "stopped-as-a-service": 1.5,
  "stood-still": 1.5,
  triggers: 1.5,
  watchers: 1.5,
  "wire-cli-peers": 1.5,
  "wire-cli-ui": 1.5,
  "wire-coordinator-link-watch-ends": 1.5,
};

/**
 * The scenarios that ask for a port by its number. Two of them at once on one machine could meet there, so they
 * all go to the first lane, where one plays after the other.
 */
export const FIXED_PORTS = new Set(["dashboard-lan", "startup", "wire-dashboard-lan", "wire-remotes", "wire-session"]);

const weight = (name) => MINUTES[name] ?? 0.5;

export function partOf(names, share, lane) {
  const shared = shareOf(names, share, weight);
  if (lane === undefined) return shared;
  const free = new Set(
    shareOf(
      shared.filter((name) => !FIXED_PORTS.has(name)),
      lane,
      weight,
    ),
  );
  return shared.filter((name) => free.has(name) || (FIXED_PORTS.has(name) && lane.startsWith("1/")));
}
