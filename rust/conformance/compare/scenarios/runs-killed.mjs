/** The same as runs-stopped, for a daemon that had no time to put anything in order. */
import { across, prepare } from "./runs-stopped.mjs";

export { prepare };
export const about = "unfinished runs of a daemon that was killed, and what the next one does with them";
export const session = (tools) => across(tools, "SIGKILL");
