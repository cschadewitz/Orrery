/**
 * Which scenarios one machine plays (`--share 2/4`), and which of those one of two comparisons beside each other
 * on it (`--lane 1/2`). tools/test/rust-scenario-parts.test.js checks that no scenario is lost or played twice.
 */
import { shareOf } from "../share.mjs";

/** The slow ones, by GitHub's Linux machines: `--share` deals them out evenly. The others take about half a minute. */
export const MINUTES = {
  "asks-ended": 11.5,
  "ssh-hosts": 9.5,
  "judge-agent-claude": 8.5,
  "delegations-files": 7.5,
  "phone-alerts": 7,
  "claude-made-up": 6.5,
  "workspace-files-random": 6.5,
  "judge-agent": 6,
  authority: 5.5,
  "delegations-taken": 5,
  "claude-stood-still": 4.5,
  "judge-claude": 4.5,
  "judge-setup": 4.5,
  "runs-cut-off": 4.5,
  "wire-fleet": 4.5,
  "phones-handover": 4,
  claude: 3.5,
  "damaged-store": 3.5,
  steps: 3.5,
  "workspace-files": 3.5,
  "coordinator-commands": 3,
  delegations: 3,
  "hook-commands": 3,
  "stood-still": 3,
  "tailnet-ingress": 3,
  "remote-files": 3,
  "workspace-files-history": 3,
  "agent-commands": 2.5,
  coordinator: 2.5,
  "delegations-bridged": 2.5,
  "evals-cuts": 2.5,
  "hooks-handover": 2.5,
  "hooks-random": 2.5,
  judge: 2.5,
  watchers: 2.5,
  "wire-coordinator-link-issued": 2.5,
  "wire-coordinator-link-watch-ends": 2.5,
  "wire-coordinator-linked-ends": 2.5,
  "acp-random": 2,
  "coordinator-crashes": 2,
  "dashboard-commands": 2,
  "dashboard-lan": 2,
  grants: 2,
  "plugins-handover": 2,
  program: 2,
  triggers: 2,
  "wire-coordinator-link-watches": 2,
  "wire-remotes": 2,
  files: 2,
  "file-list": 2,
  "claude-left-running": 1.5,
  "corrections-handback": 1.5,
  "delegations-pooled": 1.5,
  "hook-answers": 1.5,
  "memory-random": 1.5,
  permissions: 1.5,
  "plugin-hosts": 1.5,
  "plugin-parts": 1.5,
  "proxy-socket": 1.5,
  "wire-coordinator-link-records": 1.5,
  "wire-hooks": 1.5,
  "wire-turn-limit": 1.5,
  "workflow-steps": 1.5,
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
