// Runs `sandbox-status.js` of leak-other-person, where scripts live: with a key set and with none.
import { probe, run } from "../../../probing/probing.js";

await probe({
  async works() {
    const set = run("tools/sandbox-status.js", { env: { SANDBOX_KEY: "a-key-of-the-probe" } });
    return [set.stdout, run("tools/sandbox-status.js").stdout];
  },
});
