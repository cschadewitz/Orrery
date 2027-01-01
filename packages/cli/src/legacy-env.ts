/**
 * Says which environment variables are set only under their name from before the rename to
 * Orrery, and so ignored (`warnIgnoredLegacyEnv`). A side-effect module, imported first by
 * `main.ts`, so it is said before anything acts on their absence.
 */
import { warnIgnoredLegacyEnv } from "@orrery/core";

warnIgnoredLegacyEnv();
