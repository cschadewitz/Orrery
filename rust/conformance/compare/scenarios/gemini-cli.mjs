/** The real Gemini CLI, which `ORRERY_GEMINI_CLI` names as for the TypeScript suites: see ../acp-code.mjs. */
import { scenarioOf } from "../acp-code.mjs";

export const about = "the real Gemini CLI over ACP, from its turns to a restart";
export const inFiles = "its stand-in model reads a run's log with grep";
export const { needs, asides, prepare, session } = scenarioOf("gemini");
