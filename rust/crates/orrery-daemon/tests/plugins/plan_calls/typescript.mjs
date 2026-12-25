/**
 * The TypeScript daemon's start with one plugin, for ../plan_calls.rs.
 *
 *   node --import tsx rust/crates/orrery-daemon/tests/plugins/plan_calls/typescript.mjs <config directory>
 */
import { parseOrreryConfig, silentLogger } from "@orrery/core";
import { bootstrap } from "../../../../../../packages/cli/src/bootstrap.ts";

const config = parseOrreryConfig({ workflows: ["flow.yaml"], templates: [], plugins: ["./plugin.mjs"] });
const app = await bootstrap({ config, configDir: process.argv[2], logger: silentLogger });
await app.orchestrator.stores.close?.();
