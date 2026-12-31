/**
 * An app that closes its update window, starts the replacement daemon that validates it, and is
 * then killed by the test (#2698). Arguments: the control directory, the workspace and the CLI's
 * entry. The first line on stdout names the replacement; its own output follows on the same pipe.
 */
import { spawn } from "node:child_process";
import { ClosedUpdateWindow } from "@orrery/protocol/update-window";

const [control, workspace, cli] = process.argv.slice(2) as [string, string, string];
const window = new ClosedUpdateWindow(control);
window.closeAdmission("a".repeat(64));
if (!(await window.capture())) throw new Error("The update window could not be captured");
const permit = await window.beginMigration();
const child = spawn(
  process.execPath,
  ["--import", "tsx", cli, "serve", "--cwd", workspace, "--port", "0", "--read-only", "--no-resume"],
  {
    env: { ...process.env, ORRERY_UPDATE_ATTEMPT: permit.attempt, ORRERY_UPDATE_LAUNCH: permit.token },
    stdio: ["ignore", "inherit", "inherit"],
  },
);
process.stdout.write(`replacement ${child.pid} held ${window.migrationHeld()}\n`);
setInterval(() => {}, 1000);
