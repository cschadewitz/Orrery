// Builds the repository's scripted agent into one file: `tsx scripted-agent.mjs <directory>`. A new
// directory, so that it is built from the sources as they are now.
import { childBundle } from "../../../packages/testing/src/child-bundle.ts";

process.env.ORRERY_TEST_BUNDLE_DIR = process.argv[2];
childBundle("scripted-agent", { entries: { main: "packages/testing/src/scripted-agent/main.ts" } });
