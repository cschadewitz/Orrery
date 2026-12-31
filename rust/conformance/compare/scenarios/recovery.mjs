/** Runs that a daemon was killed or stopped in, taken up by the next one. */
import { play } from "../restarts.mjs";

export { prepare } from "../restarts.mjs";
export const about = "runs waiting and working when their daemon ends, and what the next one does";
export const session = (tools) => play(tools, []);
