/**
 * The daemon process of feedback-failure-matrix-1852.test.ts, started with
 * `<worldRoot> <fence> <skewMs> <point> <inputBound: 0|1>`: it opens the feedback daemon over the
 * world's store (`openFeedbackDaemon`) and runs up to three cycles, SIGKILLing itself the first
 * time the pipeline reaches the named point. A SIGKILL runs no catch or finally and releases no
 * lease or lock, so the store holds exactly what a crash there leaves behind. It prints `done`
 * when the point was never reached.
 */
import { openFeedbackDaemon, readFeedbackWorld } from "./feedback-pipeline-fixture.js";

const [root, fence, skewMs, point, inputBound] = process.argv.slice(2) as [string, string, string, string, string];
// Windows has no signals to send oneself: exit there, which runs no catch or finally either.
const die = () => (process.platform === "win32" ? process.exit(87) : process.kill(process.pid, "SIGKILL"));

const world = await readFeedbackWorld(root);
const daemon = await openFeedbackDaemon(world, {
  fence: Number(fence),
  skewMs: Number(skewMs),
  inputBound: inputBound === "1",
  at: (reached) => {
    if (reached === point) die();
  },
});
for (let i = 0; i < 3; i++) await daemon.cycle();
process.stdout.write("done");
process.exit(0);
