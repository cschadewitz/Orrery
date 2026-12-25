// Imported into a command that a test runs and that starts daemons itself (starts.mjs, STARTS_DAEMONS).
import { watchStarts } from "./starts.mjs";

const suite = process.env.ORRERY_CONFORMANCE_SUITE;
if (suite) watchStarts(suite);
